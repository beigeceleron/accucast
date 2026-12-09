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
//! How the picture is encoded is the recording's mode ([`VideoMode`]): H.264 in software,
//! lossless RGB at the canvas's size, or straight to the final codec, size and quality
//! through a hardware encoder ([`crate::encoders`]). Frames reach ffmpeg at the canvas's
//! size in every mode; a direct recording scales them there.
//!
//! Sound: the picture goes to a file beside the video's first; when the recording ends the
//! samples given to [`Recorder::audio`] (the AICA's DAC, 44100 a second from power-on, as
//! the frames are) are put with it into the video's file in the recording's sound codec
//! (FLAC, lossless, is the DAC's samples exactly once decoded). With no sound the picture
//! alone is moved there.
//!
//! Before the console starts, ffmpeg writes two frames and a moment of silence with the
//! same codecs into the same kind of file: a codec the container does not take, or an
//! encoder that does not work, is said then rather than when the run ends.

use crate::encoders::{self, AudioCodec};
use crate::options::{Video, VideoMode};
use accucast_core::display::{Display, Frame};
use anyhow::{Context, Result};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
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
    /// ffmpeg's arguments before the frames' input (a hardware device), and after it.
    input: Vec<String>,
    output: Vec<String>,
    sound: AudioCodec,
    /// What the recording is, in words.
    pub summary: String,
}

/// The video's frame rate: NTSC's and VGA's 60000/1001.
const RATE_NUM: u64 = 60000;
const RATE_DEN: u64 = 1001;

/// ffmpeg's arguments for the picture in `mode`: before the input, after it, and the
/// recording in words.
fn plan(mode: &VideoMode, canvas: (usize, usize)) -> Result<(Vec<String>, Vec<String>, String)> {
    let s = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let (w, h) = canvas;
    Ok(match mode {
        VideoMode::Standard => (vec![], s(&["-c:v", "libx264", "-preset", "medium", "-crf", "16", "-pix_fmt", "yuv420p"]), format!("{w}x{h}, H.264")),
        VideoMode::Lossless => (vec![], s(&["-c:v", "libx264rgb", "-preset", "ultrafast", "-qp", "0"]), format!("{w}x{h}, lossless RGB H.264")),
        VideoMode::Direct(d) => {
            anyhow::ensure!((1..=4).contains(&d.scale), "--video-scale is 1 to 4, not {}", d.scale);
            let e = encoders::cached()?.choose(d.encoder.as_deref(), d.codec)?;
            let what = format!("{}x{}, {}, {} quality", w * d.scale as usize, h * d.scale as usize, e.label(), format!("{:?}", d.quality).to_lowercase());
            (e.input_args(), e.output_args(d.scale, d.quality), what)
        }
    })
}

impl Recorder {
    /// A recorder writing `v.path` (any format ffmpeg infers from the name) on `v.size`'s
    /// canvas. ffmpeg starts with the first field.
    pub fn new(v: &Video) -> Result<Self> {
        let path = v.path.clone();
        let (w, h) = v.size;
        encoders::ffmpeg().arg("-version").stdout(Stdio::null()).status().context("running ffmpeg (needed for --video)")?;
        let (input, output, what) = plan(&v.mode, v.size)?;
        let sound = v.audio();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let picture = path.with_file_name(format!(".picture-{name}"));
        let r = Self {
            path,
            picture,
            audio: Default::default(),
            canvas: (w, h),
            child: None,
            buf: vec![0; w * h * 3],
            frames: 0,
            input,
            output,
            sound,
            summary: format!("{what}; {} sound", format!("{sound:?}").to_lowercase()),
        };
        r.check(&name)?;
        Ok(r)
    }

    /// Write two frames and a moment of silence the way the recording will, to a file of
    /// the same kind beside it: whether ffmpeg can, before the console starts.
    fn check(&self, name: &str) -> Result<()> {
        let (w, h) = self.canvas;
        let check = self.path.with_file_name(format!(".check-{name}"));
        let out = encoders::ffmpeg()
            .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"])
            .args(&self.input)
            .args(["-f", "lavfi", "-i", &format!("color=c=black:s={w}x{h}:r={RATE_NUM}/{RATE_DEN}:d=0.04")])
            .args(["-f", "lavfi", "-i", "anullsrc=r=44100:cl=stereo:d=0.04"])
            .args(&self.output)
            .args(self.sound.args())
            .arg(&check)
            .stdin(Stdio::null())
            .output()
            .context("running ffmpeg (needed for --video)")?;
        let _ = std::fs::remove_file(&check);
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let err: Vec<&str> = err.lines().filter(|l| !l.trim().is_empty()).take(3).collect();
            anyhow::bail!("ffmpeg cannot write this recording ({}) to {}: {}", self.summary, self.path.display(), err.join(" / "));
        }
        Ok(())
    }

    /// The recording's sound: what is in it when the recording ends goes into the file.
    pub fn audio(&self) -> Audio {
        self.audio.clone()
    }

    fn start(&mut self) -> Result<()> {
        let (w, h) = self.canvas;
        let mut child = encoders::ffmpeg()
            .args(["-y", "-loglevel", "error"])
            .args(&self.input)
            .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-s", &format!("{w}x{h}")])
            .args(["-r", &format!("{RATE_NUM}/{RATE_DEN}"), "-i", "-"])
            .args(&self.output)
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
        let status = encoders::ffmpeg()
            .args(["-y", "-loglevel", "error", "-i"])
            .arg(&self.picture)
            .args(["-f", "s16le", "-ar", "44100", "-ac", "2", "-i"])
            .arg(&raw)
            .args(["-c:v", "copy"])
            .args(self.sound.args())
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
