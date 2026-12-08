//! Recording what the console shows to a video file, through `ffmpeg`.
//!
//! The video runs at 59.94 frames a second of console time, however fast the emulator
//! ran: each frame shows the last field the display controller read
//! ([`accucast_core::display`]) by then. At the 59.94 Hz of NTSC and VGA that is one frame per
//! field; the reset timing before the boot ROM sets a mode (59.83 Hz) or PAL's 50 Hz
//! repeat or drop one now and then. The picture changes size with the video mode (the
//! boot ROM's first fields use the reset timing), so each one is centred on a fixed
//! canvas: cropped if larger, the rest black.
//!
//! Sound: the picture goes to a file beside the video's first; when the recording ends the
//! samples given to [`Recorder::audio`] (the AICA's DAC, 44100 a second from power-on, as
//! the frames are) are put with it into the video's file: AAC, or with `flac` FLAC,
//! lossless (decoded, the track is the DAC's samples exactly, for comparing with other
//! recordings). With no sound the picture alone is moved there.

use anyhow::{Context, Result};
use accucast_core::display::{Display, Frame};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

/// Where the recording's sound goes: filled before the recorder finishes.
pub type Audio = Arc<Mutex<Vec<[i16; 2]>>>;

pub struct Recorder {
    path: PathBuf,
    /// The picture alone, until it is put with the sound.
    picture: PathBuf,
    audio: Audio,
    canvas: (usize, usize),
    child: Option<(Child, ChildStdin)>,
    buf: Vec<u8>,
    /// Frames written so far.
    frames: u64,
    /// The sound as FLAC (lossless) rather than AAC.
    flac: bool,
}

/// The video's frame rate: NTSC's and VGA's 60000/1001.
const RATE_NUM: u64 = 60000;
const RATE_DEN: u64 = 1001;

impl Recorder {
    /// A recorder writing `path` (any format ffmpeg infers from the name) on a
    /// `width` x `height` canvas. ffmpeg starts with the first field.
    pub fn new(path: PathBuf, width: usize, height: usize, flac: bool) -> Result<Self> {
        Command::new("ffmpeg").arg("-version").stdout(Stdio::null()).status().context("running ffmpeg (needed for --video)")?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let picture = path.with_file_name(format!(".picture-{name}"));
        Ok(Self { path, picture, audio: Default::default(), canvas: (width, height), child: None, buf: vec![0; width * height * 3], frames: 0, flac })
    }

    /// The recording's sound: what is in it when the recording ends goes into the file.
    pub fn audio(&self) -> Audio {
        self.audio.clone()
    }

    fn start(&mut self) -> Result<()> {
        let (w, h) = self.canvas;
        let mut child = Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", &format!("{w}x{h}")])
            .args(["-r", &format!("{RATE_NUM}/{RATE_DEN}"), "-i", "-", "-c:v", "libx264", "-preset", "medium", "-crf", "16"])
            .args(["-pix_fmt", "yuv420p"])
            // An MP4 that can be cut off (the emulator killed) and still play.
            .args(if self.path.extension().is_some_and(|e| e == "mp4" || e == "mov") {
                &["-movflags", "+frag_keyframe+empty_moov+default_base_moof"][..]
            } else {
                &[][..]
            })
            .arg(&self.picture)
            .stdin(Stdio::piped())
            .spawn()
            .context("starting ffmpeg")?;
        let stdin = child.stdin.take().unwrap();
        self.child = Some((child, stdin));
        Ok(())
    }

    /// Close the video: ffmpeg finishes the picture, then puts it with the sound.
    pub fn finish(&mut self) -> Result<()> {
        let Some((mut child, stdin)) = self.child.take() else { return Ok(()) };
        drop(stdin);
        let status = child.wait()?;
        anyhow::ensure!(status.success(), "ffmpeg failed: {status}");
        let audio = std::mem::take(&mut *self.audio.lock().unwrap());
        if audio.is_empty() {
            std::fs::rename(&self.picture, &self.path)?;
            return Ok(());
        }
        let raw = self.picture.with_extension("pcm");
        let bytes: Vec<u8> = audio.iter().flat_map(|s| s.iter().flat_map(|v| v.to_le_bytes())).collect();
        std::fs::write(&raw, bytes)?;
        let status = Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-i"])
            .arg(&self.picture)
            .args(["-f", "s16le", "-ar", "44100", "-ac", "2", "-i"])
            .arg(&raw)
            .args(["-c:v", "copy"])
            .args(if self.flac { &["-c:a", "flac"][..] } else { &["-c:a", "aac", "-b:a", "192k"][..] })
            .arg(&self.path)
            .status()
            .context("running ffmpeg to add the sound")?;
        anyhow::ensure!(status.success(), "ffmpeg failed adding the sound: {status}");
        std::fs::remove_file(&raw)?;
        std::fs::remove_file(&self.picture)?;
        Ok(())
    }
}

impl Display for Recorder {
    fn field(&mut self, frame: &Frame, cycle: u64, _rate: f64) {
        // The frames due by this cycle: this picture fills those not yet written.
        let due = (cycle as u128 * RATE_NUM as u128 / (accucast_core::spg::CPU_HZ as u128 * RATE_DEN as u128)) as u64 + 1;
        if due <= self.frames {
            return;
        }
        if self.child.is_none()
            && let Err(e) = self.start()
        {
            eprintln!("video: {e:#}");
            return;
        }
        let (w, h) = self.canvas;
        self.buf.fill(0);
        // Centre the picture on the canvas.
        let (fx, cx) = if frame.width > w { ((frame.width - w) / 2, 0) } else { (0, (w - frame.width) / 2) };
        let (fy, cy) = if frame.height > h { ((frame.height - h) / 2, 0) } else { (0, (h - frame.height) / 2) };
        let cols = frame.width.min(w);
        for row in 0..frame.height.min(h) {
            let src = ((fy + row) * frame.width + fx) * 3;
            let dst = ((cy + row) * w + cx) * 3;
            self.buf[dst..dst + cols * 3].copy_from_slice(&frame.rgb[src..src + cols * 3]);
        }
        while self.frames < due {
            if let Some((_, stdin)) = &mut self.child
                && stdin.write_all(&self.buf).is_err()
            {
                eprintln!("video: ffmpeg stopped taking frames");
                self.child = None;
            }
            self.frames += 1;
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}
