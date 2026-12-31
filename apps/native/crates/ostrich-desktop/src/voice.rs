//! Voice messages: recorded from the microphone into AAC in MP4 (the format
//! every Ostrich app plays: iOS cannot play WebM), and played back. Received
//! voice messages are AAC in MP4 from the phones and most browsers, or Opus
//! in WebM or Ogg from the rest; both play here.

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use ostrich_core::crypto;
use rodio::Source;

/// As in the apps (features/chat/voice.ts).
pub const MAX_MS: u64 = 10 * 60_000;
/// Shorter is a tap by mistake.
pub const MIN_MS: u64 = 700;
pub const WAVEFORM_BARS: usize = 48;
const LEVEL_EVERY_MS: u64 = 100;
/// Mono AAC at 64 kbit/s: about half a megabyte a minute.
const BITRATE: u32 = 64_000;
/// Samples in one AAC frame.
const AAC_FRAME: u32 = 1024;

/// A finished recording, ready to send.
pub struct Recording {
    pub m4a: Vec<u8>,
    pub duration_ms: i64,
    pub waveform: String,
}

/// Loudness 0-1 from a block of samples, as the apps meter it: dBFS mapped
/// from -50..0.
fn level(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
    if rms <= 0.0 {
        return 0.0;
    }
    ((20.0 * rms.log10() + 50.0) / 50.0).clamp(0.0, 1.0)
}

/// The levels sampled while recording, as WAVEFORM_BARS bars scaled to the
/// loudest, in base64 (one byte each): the apps' encodeWaveform.
pub fn encode_waveform(levels: &[f32]) -> String {
    let mut bars = [0u8; WAVEFORM_BARS];
    if !levels.is_empty() {
        for (i, bar) in bars.iter_mut().enumerate() {
            let from = i * levels.len() / WAVEFORM_BARS;
            let to = (from + 1).max((i + 1) * levels.len() / WAVEFORM_BARS);
            let peak = levels[from..to.min(levels.len())].iter().copied().fold(0.0f32, f32::max);
            *bar = (peak * 255.0).round() as u8;
        }
        let loudest = f32::from(*bars.iter().max().unwrap_or(&0)).max(1.0);
        for bar in &mut bars {
            *bar = (f32::from(*bar) / loudest * 255.0).round() as u8;
        }
    }
    crypto::b64(&bars)
}

fn mp4_box(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let len: usize = 8 + parts.iter().map(|p| p.len()).sum::<usize>();
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&(len as u32).to_be_bytes());
    out.extend_from_slice(kind);
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

/// A box with a version (0) and flags.
fn full_box(kind: &[u8; 4], flags: u32, parts: &[&[u8]]) -> Vec<u8> {
    let head = flags.to_be_bytes();
    let mut all: Vec<&[u8]> = vec![&head];
    all.extend_from_slice(parts);
    mp4_box(kind, &all)
}

/// An MPEG-4 descriptor (ISO/IEC 14496-1), short enough for a one-byte length.
fn descriptor(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag, body.len() as u8];
    out.extend_from_slice(body);
    out
}

const MATRIX: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];

fn be32(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// AAC frames into an .m4a file (ISO/IEC 14496-12 and -14), the index first
/// so it plays while it downloads. The edit list skips the encoder's priming
/// samples, so the voice starts at once.
fn mux_m4a(frames: &[Vec<u8>], sample_rate: u32, samples: u64, priming: u32) -> Result<Vec<u8>, String> {
    const RATES: [u32; 13] = [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
    ];
    if !RATES.contains(&sample_rate) {
        return Err(format!("The microphone's rate ({sample_rate} Hz) cannot be recorded"));
    }
    let count = frames.len() as u32;
    let media_duration = count * AAC_FRAME;
    let duration_ms = (samples * 1000 / u64::from(sample_rate)) as u32;
    let ftyp = mp4_box(b"ftyp", &[b"M4A ", &512u32.to_be_bytes(), b"M4A isomiso2mp41"]);

    let moov = |data_offset: u32| {
        let mvhd = full_box(
            b"mvhd",
            0,
            &[
                &be32(&[0, 0, 1000, duration_ms, 0x0001_0000]),
                &[0x01, 0x00, 0, 0],
                &[0; 8],
                &be32(&MATRIX),
                &[0; 24],
                &be32(&[2]),
            ],
        );
        let tkhd = full_box(
            b"tkhd",
            3,
            &[
                &be32(&[0, 0, 1, 0, duration_ms, 0, 0]),
                &[0, 0, 0, 0, 0x01, 0x00, 0, 0],
                &be32(&MATRIX),
                &be32(&[0, 0]),
            ],
        );
        let elst = full_box(b"elst", 0, &[&be32(&[1, duration_ms, priming, 0x0001_0000])]);
        let edts = mp4_box(b"edts", &[&elst]);
        // Language "und", packed in three 5-bit letters.
        let mdhd = full_box(b"mdhd", 0, &[&be32(&[0, 0, sample_rate, media_duration]), &[0x55, 0xC4, 0, 0]]);
        let hdlr = full_box(b"hdlr", 0, &[&[0; 4], b"soun", &[0; 12], b"SoundHandler\0"]);
        let smhd = full_box(b"smhd", 0, &[&[0; 4]]);
        let url = full_box(b"url ", 1, &[]);
        let dref = full_box(b"dref", 0, &[&be32(&[1]), &url]);
        let dinf = mp4_box(b"dinf", &[&dref]);

        let asc = rusty_aac::audio_specific_config_bytes(sample_rate, 1);
        let mut config = vec![0x40, (0x05 << 2) | 1, 0, 0x06, 0x00];
        config.extend_from_slice(&be32(&[BITRATE, BITRATE]));
        config.extend_from_slice(&descriptor(0x05, &asc));
        let mut es = vec![0, 0, 0];
        es.extend_from_slice(&descriptor(0x04, &config));
        // SLConfigDescriptor: predefined 2, as MP4 files must have it.
        es.extend_from_slice(&descriptor(0x06, &[0x02]));
        let esds = full_box(b"esds", 0, &[&descriptor(0x03, &es)]);
        let mp4a = mp4_box(
            b"mp4a",
            &[
                &[0; 6],
                &[0, 1],
                &[0; 8],
                &[0, 1, 0, 16],
                &[0; 4],
                &(sample_rate << 16).to_be_bytes(),
                &esds,
            ],
        );
        let stsd = full_box(b"stsd", 0, &[&be32(&[1]), &mp4a]);
        let stts = full_box(b"stts", 0, &[&be32(&[1, count, AAC_FRAME])]);
        let stsc = full_box(b"stsc", 0, &[&be32(&[1, 1, count, 1])]);
        let sizes: Vec<u32> = frames.iter().map(|f| f.len() as u32).collect();
        let stsz = full_box(b"stsz", 0, &[&be32(&[0, count]), &be32(&sizes)]);
        let stco = full_box(b"stco", 0, &[&be32(&[1, data_offset])]);
        let stbl = mp4_box(b"stbl", &[&stsd, &stts, &stsc, &stsz, &stco]);
        let minf = mp4_box(b"minf", &[&smhd, &dinf, &stbl]);
        let mdia = mp4_box(b"mdia", &[&mdhd, &hdlr, &minf]);
        let trak = mp4_box(b"trak", &[&tkhd, &edts, &mdia]);
        mp4_box(b"moov", &[&mvhd, &trak])
    };
    let moov_len = moov(0).len();
    let data_offset = u32::try_from(ftyp.len() + moov_len + 8).map_err(|_| "too long")?;
    let data: Vec<u8> = frames.concat();
    let mdat = mp4_box(b"mdat", &[&data]);
    Ok([ftyp, moov(data_offset), mdat].concat())
}

/// Mono samples into AAC frames, as they come.
struct Encoder {
    aac: rusty_aac::AacEncoder,
    rate: u32,
    frames: Vec<Vec<u8>>,
    samples: u64,
}

impl Encoder {
    fn new(rate: u32) -> Self {
        let mut aac = rusty_aac::AacEncoder::new(rusty_aac::AacEncoderConfig {
            bitrate_bps: BITRATE,
            ..Default::default()
        });
        aac.set_streaming(true);
        Self {
            aac,
            rate,
            frames: Vec::new(),
            samples: 0,
        }
    }

    fn push(&mut self, mono: &[f32]) -> Result<(), String> {
        self.aac.push_pcm(mono, 1, self.rate).map_err(|e| e.to_string())?;
        self.samples += mono.len() as u64;
        while let Ok(p) = self.aac.next_packet() {
            self.frames.push(p.data);
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<u8>, String> {
        self.aac.finish();
        while let Ok(p) = self.aac.next_packet() {
            self.frames.push(p.data);
        }
        mux_m4a(&self.frames, self.rate, self.samples, self.aac.priming_samples())
    }
}

/// Recording from the default microphone, on a thread of its own.
pub struct Recorder {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Result<Recording, String>>,
}

impl Recorder {
    /// Starts recording; `tick` gets the time so far and the loudness about
    /// ten times a second.
    pub fn start(tick: impl Fn(u64, f32) + Send + 'static) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel();
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name("voice-recorder".into())
            .spawn(move || record(&flag, &ready_tx, &tick))
            .map_err(|e| e.to_string())?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self { stop, thread }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(thread
                .join()
                .ok()
                .and_then(Result::err)
                .unwrap_or_else(|| "The microphone cannot be opened".into())),
        }
    }

    /// Stops and makes the file (blocking: call it off the window's thread).
    pub fn finish(self) -> Result<Recording, String> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.join().map_err(|_| "Recording failed".to_owned())?
    }

    /// Stops and throws the recording away.
    pub fn cancel(self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn record(stop: &AtomicBool, ready: &mpsc::Sender<Result<(), String>>, tick: &dyn Fn(u64, f32)) -> Result<Recording, String> {
    let opened = rodio::microphone::MicrophoneBuilder::new()
        .default_device()
        .and_then(|b| b.default_config())
        .map_err(|e| e.to_string())
        .and_then(|b| b.open_stream().map_err(|e| e.to_string()));
    let mic = match opened {
        Ok(m) => m,
        Err(e) => {
            let e = format!("The microphone cannot be opened: {e}");
            let _ = ready.send(Err(e.clone()));
            return Err(e);
        }
    };
    let channels = usize::from(mic.channels().get());
    let rate = mic.sample_rate().get();
    let mut encoder = Encoder::new(rate);
    let _ = ready.send(Ok(()));

    let per_level = (u64::from(rate) * LEVEL_EVERY_MS / 1000) as usize;
    let max_frames = u64::from(rate) * MAX_MS / 1000;
    let mut block = Vec::with_capacity(per_level);
    let mut levels = Vec::new();
    let mut frame = Vec::with_capacity(channels);
    let mut total: u64 = 0;
    for sample in mic {
        frame.push(sample);
        if frame.len() < channels {
            continue;
        }
        block.push(frame.iter().sum::<f32>() / channels as f32);
        frame.clear();
        total += 1;
        if block.len() >= per_level {
            encoder.push(&block)?;
            let l = level(&block);
            levels.push(l);
            block.clear();
            tick(total * 1000 / u64::from(rate), l);
            if stop.load(Ordering::Relaxed) || total >= max_frames {
                break;
            }
        }
    }
    if !block.is_empty() {
        encoder.push(&block)?;
    }
    if stop.load(Ordering::Relaxed) && total * 1000 / u64::from(rate) < MIN_MS {
        return Err("Too short: hold on a little longer".into());
    }
    Ok(Recording {
        m4a: encoder.finish()?,
        duration_ms: (total * 1000 / u64::from(rate)) as i64,
        waveform: encode_waveform(&levels),
    })
}

/// Opus in WebM or Ogg, decoded whole (voice messages are short).
fn decode_opus(bytes: Vec<u8>, mime: &str) -> Result<rodio::buffer::SamplesBuffer, String> {
    use symphonia::core::codecs::CODEC_TYPE_OPUS;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let mut hint = Hint::new();
    hint.with_extension(if mime == "audio/ogg" { "ogg" } else { "webm" });
    let source = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let probed = symphonia::default::get_probe()
        .format(&hint, source, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| e.to_string())?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec == CODEC_TYPE_OPUS)
        .map(|t| t.id)
        .ok_or("This voice message cannot be played")?;
    let mut decoder = opus_decoder::OpusDecoder::new(48_000, 1).map_err(|e| format!("{e:?}"))?;
    let mut pcm = Vec::new();
    let mut buf = vec![0f32; 5760];
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != track {
            continue;
        }
        if let Ok(n) = decoder.decode_float(&packet.data, &mut buf, false) {
            pcm.extend_from_slice(&buf[..n]);
        }
    }
    let one = std::num::NonZero::new(1).expect("1");
    let rate = std::num::NonZero::new(48_000).expect("48 000");
    Ok(rodio::buffer::SamplesBuffer::new(one, rate, pcm))
}

/// What is playing, for the window.
#[derive(Clone, Debug, Default)]
pub struct Playing {
    /// The file's id; empty when nothing plays.
    pub id: String,
    pub paused: bool,
    pub position_ms: u64,
    pub error: String,
}

enum Command {
    Play { id: String, bytes: Vec<u8>, mime: String },
    Toggle,
    Stop,
}

/// Plays one voice message at a time, on a thread of its own (the sound
/// device is opened the first time something plays).
#[derive(Clone)]
pub struct Player {
    tx: mpsc::Sender<Command>,
}

impl Player {
    pub fn new(report: impl Fn(Playing) + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("voice-player".into())
            .spawn(move || play_loop(&rx, &report));
        Self { tx }
    }

    pub fn play(&self, id: String, bytes: Vec<u8>, mime: String) {
        let _ = self.tx.send(Command::Play { id, bytes, mime });
    }

    pub fn toggle(&self) {
        let _ = self.tx.send(Command::Toggle);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Command::Stop);
    }
}

fn play_loop(rx: &mpsc::Receiver<Command>, report: &dyn Fn(Playing)) {
    let mut sink: Option<rodio::MixerDeviceSink> = None;
    let mut player: Option<rodio::Player> = None;
    let mut now = Playing::default();
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Command::Play { id, bytes, mime }) => {
                if let Some(p) = player.take() {
                    p.stop();
                }
                if sink.is_none() {
                    match rodio::DeviceSinkBuilder::open_default_sink() {
                        Ok(mut s) => {
                            s.log_on_drop(false);
                            sink = Some(s);
                        }
                        Err(e) => {
                            report(Playing {
                                error: format!("No sound device: {e}"),
                                ..Default::default()
                            });
                            continue;
                        }
                    }
                }
                let Some(s) = &sink else { continue };
                let p = rodio::Player::connect_new(s.mixer());
                let source: Result<Box<dyn Source + Send>, String> = if mime == "audio/webm" || mime == "audio/ogg" {
                    decode_opus(bytes, &mime).map(|b| Box::new(b) as Box<dyn Source + Send>)
                } else {
                    // Seekable with its length: phones write the index after the audio.
                    let len = bytes.len() as u64;
                    rodio::Decoder::builder()
                        .with_data(Cursor::new(bytes))
                        .with_byte_len(len)
                        .with_seekable(true)
                        .with_mime_type(&mime)
                        .build()
                        .map(|d| Box::new(d) as Box<dyn Source + Send>)
                        .map_err(|_| "This voice message cannot be played".to_owned())
                };
                match source {
                    Ok(source) => {
                        p.append(source);
                        p.play();
                        player = Some(p);
                        now = Playing { id, ..Default::default() };
                        report(now.clone());
                    }
                    Err(error) => {
                        now = Playing::default();
                        report(Playing {
                            error,
                            ..Default::default()
                        });
                    }
                }
            }
            Ok(Command::Toggle) => {
                if let Some(p) = &player {
                    if p.is_paused() {
                        p.play();
                    } else {
                        p.pause();
                    }
                    now.paused = p.is_paused();
                    report(now.clone());
                }
            }
            Ok(Command::Stop) => {
                if let Some(p) = player.take() {
                    p.stop();
                }
                now = Playing::default();
                report(now.clone());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(p) = &player {
                    if p.empty() {
                        player = None;
                        now = Playing::default();
                        report(now.clone());
                    } else if !p.is_paused() {
                        now.position_ms = p.get_pos().as_millis() as u64;
                        report(now.clone());
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waveform_as_the_apps_write_it() {
        assert_eq!(crypto::unb64(&encode_waveform(&[])).unwrap(), vec![0u8; WAVEFORM_BARS]);
        let levels: Vec<f32> = (0..96).map(|i| if i < 48 { 0.25 } else { 0.5 }).collect();
        let bars = crypto::unb64(&encode_waveform(&levels)).unwrap();
        assert_eq!(bars.len(), WAVEFORM_BARS);
        assert_eq!(bars[0], 128);
        assert_eq!(bars[47], 255);
    }

    #[test]
    fn loudness() {
        assert_eq!(level(&[]), 0.0);
        assert_eq!(level(&[0.0; 10]), 0.0);
        assert!((level(&[1.0, -1.0]) - 1.0).abs() < 1e-6);
        assert!(level(&[0.01; 100]) < 0.25);
    }

    #[test]
    fn aac_in_mp4_plays_back() {
        // A second of a 440 Hz tone, encoded and muxed here, decoded by the
        // same decoder that plays received voice messages.
        let rate = 48_000;
        let tone: Vec<f32> = (0..rate)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 0.5)
            .collect();
        let mut enc = Encoder::new(rate);
        for chunk in tone.chunks(4800) {
            enc.push(chunk).unwrap();
        }
        let m4a = enc.finish().unwrap();
        assert_eq!(&m4a[4..8], b"ftyp");
        let decoded = rodio::Decoder::try_from(Cursor::new(m4a)).unwrap();
        assert_eq!(decoded.sample_rate().get(), rate);
        let samples: Vec<f32> = decoded.collect();
        assert!(samples.len() >= rate as usize);
        assert!(level(&samples[rate as usize / 2..rate as usize / 2 + 4800]) > 0.8);
    }
}
