//! The video encoders a recording can use, found by asking the installed ffmpeg.
//!
//! An encoder ffmpeg lists is not one that works: builds commonly carry NVENC, AMF and QSV
//! whatever the host's GPU, and Vulkan's need a driver with video encoding. So each hardware
//! encoder the build has is tried with a short real encode, the arguments a recording would
//! give it included, and only those that finish count. The answer is kept in the cache
//! folder (`encoders.toml`), keyed by ffmpeg's path, its version and the host's GPU device
//! nodes, and asked again when one of those changes (or by `accucast video-probe`).
//!
//! Each family needs its own setup (a device to upload frames to, or none) and reads quality
//! on its own scale; [`Encoder::input_args`] and [`Encoder::output_args`] hold both. The
//! quality scales were checked on hardware for VAAPI and QSV (Intel Arc); those of NVENC,
//! AMF, VideoToolbox and Vulkan follow ffmpeg's option ranges and documentation, and the
//! probe confirms only that the encoder runs with them.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A video codec a hardware encoder makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    H264,
    Hevc,
    Av1,
}

impl Codec {
    pub const ALL: [Codec; 3] = [Codec::H264, Codec::Hevc, Codec::Av1];

    /// As in ffmpeg's encoder names.
    pub fn name(self) -> &'static str {
        match self {
            Codec::H264 => "h264",
            Codec::Hevc => "hevc",
            Codec::Av1 => "av1",
        }
    }
}

/// How much picture is kept against the file's size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    High,
    #[default]
    Standard,
    Small,
}

impl Quality {
    pub const ALL: [Quality; 3] = [Quality::High, Quality::Standard, Quality::Small];

    fn index(self) -> usize {
        self as usize
    }
}

/// The sound's codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum AudioCodec {
    /// 192 kb/s.
    Aac,
    /// 160 kb/s (resampled to 48 kHz, Opus's rate).
    Opus,
    /// Lossless: decoded, the DAC's samples exactly.
    Flac,
    /// 256 kb/s.
    Mp3,
}

impl AudioCodec {
    pub const ALL: [AudioCodec; 4] = [AudioCodec::Aac, AudioCodec::Opus, AudioCodec::Flac, AudioCodec::Mp3];

    /// The ffmpeg encoder.
    pub fn encoder(self) -> &'static str {
        match self {
            AudioCodec::Aac => "aac",
            AudioCodec::Opus => "libopus",
            AudioCodec::Flac => "flac",
            AudioCodec::Mp3 => "libmp3lame",
        }
    }

    pub fn args(self) -> Vec<String> {
        let bitrate = match self {
            AudioCodec::Aac => Some("192k"),
            AudioCodec::Opus => Some("160k"),
            AudioCodec::Flac => None,
            AudioCodec::Mp3 => Some("256k"),
        };
        let mut a = strings(&["-c:a", self.encoder()]);
        if let Some(b) = bitrate {
            a.extend(strings(&["-b:a", b]));
        }
        a
    }
}

/// A family of hardware encoders, in the order `auto` prefers them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Family {
    /// NVIDIA, any OS.
    Nvenc,
    /// Apple's, macOS.
    VideoToolbox,
    /// AMD's, Windows (and Linux with AMD's own driver).
    Amf,
    /// Intel and AMD on Linux, through a render node.
    Vaapi,
    /// Intel's Quick Sync.
    Qsv,
    /// Vulkan Video, where the driver has encoding (ffmpeg 7.1 on).
    Vulkan,
}

impl Family {
    pub const ALL: [Family; 6] = [Family::Nvenc, Family::VideoToolbox, Family::Amf, Family::Vaapi, Family::Qsv, Family::Vulkan];

    /// The suffix of its ffmpeg encoders' names.
    pub fn suffix(self) -> &'static str {
        match self {
            Family::Nvenc => "nvenc",
            Family::VideoToolbox => "videotoolbox",
            Family::Amf => "amf",
            Family::Vaapi => "vaapi",
            Family::Qsv => "qsv",
            Family::Vulkan => "vulkan",
        }
    }

    /// Whether it can be on this host's OS at all.
    fn possible(self) -> bool {
        match self {
            Family::VideoToolbox => cfg!(target_os = "macos"),
            Family::Vaapi => cfg!(any(target_os = "linux", target_os = "freebsd")),
            Family::Amf => cfg!(any(target_os = "windows", target_os = "linux")),
            _ => true,
        }
    }

    /// Frames are uploaded to a device of its own before encoding.
    fn uploads(self) -> bool {
        matches!(self, Family::Vaapi | Family::Qsv | Family::Vulkan)
    }
}

/// One hardware encoder: a family's encoder for a codec, on a device where the family
/// names one (VAAPI's render node).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Encoder {
    pub family: Family,
    pub codec: Codec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

impl Encoder {
    /// ffmpeg's name for it, e.g. `hevc_vaapi`.
    pub fn name(&self) -> String {
        format!("{}_{}", self.codec.name(), self.family.suffix())
    }

    /// As `--video-encoder` takes it: the name, with `:device` where there is one.
    pub fn label(&self) -> String {
        match &self.device {
            Some(d) => format!("{}:{d}", self.name()),
            None => self.name(),
        }
    }

    /// Whether `--video-encoder`'s `spec` names this one: its name, or its name and device.
    pub fn matches(&self, spec: &str) -> bool {
        match spec.split_once(':') {
            Some((name, dev)) => name == self.name() && self.device.as_deref() == Some(dev),
            None => spec == self.name(),
        }
    }

    /// The family's quality setting for `q`, on the encoder's own scale.
    fn quality(&self, q: Quality) -> u32 {
        // High, standard, small.
        let qp51 = [18, 23, 28];
        let qp255 = [72, 100, 128];
        let table = match (self.family, self.codec) {
            (Family::VideoToolbox, _) => [75, 60, 45], // 1-100, higher is better
            (Family::Nvenc, Codec::Av1) => [24, 30, 36], // -cq 0-63
            (Family::Qsv, Codec::Av1) => [22, 27, 32], // measured: steeper than H.264's
            (Family::Vaapi | Family::Amf | Family::Vulkan, Codec::Av1) => qp255,
            _ => qp51,
        };
        table[q.index()]
    }

    /// Before the input: the device frames are uploaded to.
    pub fn input_args(&self) -> Vec<String> {
        match self.family {
            Family::Vaapi => strings(&["-vaapi_device", self.device.as_deref().unwrap_or("/dev/dri/renderD128")]),
            Family::Qsv => strings(&["-init_hw_device", "qsv=hw", "-filter_hw_device", "hw"]),
            Family::Vulkan => strings(&["-init_hw_device", "vulkan=vk", "-filter_hw_device", "vk"]),
            _ => Vec::new(),
        }
    }

    /// After the input: the picture scaled up `scale` times (nearest neighbour, each
    /// console pixel a square block), uploaded if the family needs it, and encoded at `q`.
    pub fn output_args(&self, scale: u32, q: Quality) -> Vec<String> {
        let mut filters = Vec::new();
        if scale > 1 {
            filters.push(format!("scale=iw*{scale}:ih*{scale}:flags=neighbor"));
        }
        filters.push("format=nv12".into());
        if self.family.uploads() {
            filters.push(if self.family == Family::Qsv { "hwupload=extra_hw_frames=64" } else { "hwupload" }.into());
        }
        let n = self.quality(q).to_string();
        let mut a = strings(&["-vf", &filters.join(","), "-c:v", &self.name()]);
        a.extend(match self.family {
            Family::Nvenc => strings(&["-preset", "p5", "-rc", "vbr", "-cq", &n, "-b:v", "0"]),
            Family::VideoToolbox => strings(&["-q:v", &n]),
            Family::Amf => strings(&["-rc", "cqp", "-qp_i", &n, "-qp_p", &n]),
            // `-qp` is ignored by av1_vaapi; `-global_quality` is the QP for every codec. (`:v`:
            // a quality of its own stops libopus, which takes only a bitrate.)
            Family::Vaapi => strings(&["-rc_mode", "CQP", "-global_quality:v", &n]),
            Family::Qsv => strings(&["-global_quality:v", &n]),
            Family::Vulkan => strings(&["-rc_mode", "cqp", "-qp", &n]),
        });
        if self.codec == Codec::Hevc {
            // What Apple's players look for in MP4 and MOV.
            a.extend(strings(&["-tag:v", "hvc1"]));
        }
        a
    }
}

fn strings(s: &[&str]) -> Vec<String> {
    s.iter().map(|s| s.to_string()).collect()
}

/// A hardware encoder tried, and why it does not work if it does not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tried {
    #[serde(flatten)]
    pub encoder: Encoder,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What the installed ffmpeg can do for a recording.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Probe {
    /// What the answer holds for: ffmpeg's path and version, the host's GPU devices.
    pub key: String,
    /// libx264 (the standard recording) and libx264rgb (the lossless one) are built in.
    pub x264: bool,
    pub x264rgb: bool,
    /// The sound codecs built in.
    pub audio: Vec<AudioCodec>,
    /// Every hardware encoder the build has that could be on this OS, in [`Family::ALL`]'s
    /// order.
    pub tried: Vec<Tried>,
}

impl Probe {
    /// The hardware encoders that work.
    pub fn working(&self) -> impl Iterator<Item = &Encoder> {
        self.tried.iter().filter(|t| t.error.is_none()).map(|t| &t.encoder)
    }

    /// The encoder `spec` names (`auto` or empty: the first that works for `codec`).
    pub fn choose(&self, spec: Option<&str>, codec: Option<Codec>) -> Result<Encoder> {
        let spec = spec.filter(|s| !s.is_empty() && *s != "auto");
        let found = match spec {
            Some(s) => self.working().find(|e| e.matches(s)),
            None => self.working().find(|e| e.codec == codec.unwrap_or(Codec::H264)),
        };
        match (found, spec) {
            (Some(e), _) if codec.is_some_and(|c| c != e.codec) => bail!("--video-encoder {} makes {}, not {}", e.label(), e.codec.name(), codec.unwrap().name()),
            (Some(e), _) => Ok(e.clone()),
            (None, Some(s)) => match self.tried.iter().find(|t| t.encoder.matches(s)) {
                Some(Tried { error: Some(why), .. }) => bail!("the {s} encoder does not work here: {why}"),
                _ => bail!("ffmpeg has no {s} encoder here (`accucast video-probe` lists those that work)"),
            },
            (None, None) => {
                let c = codec.unwrap_or(Codec::H264).name();
                bail!("no hardware encoder for {c} works here (`accucast video-probe` says why); --video-mode lossless records without one")
            }
        }
    }
}

/// `program` as the PATH finds it.
fn find_in_path(program: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) { format!("{program}.exe") } else { program.to_string() };
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(&exe)).find(|p| p.is_file())
}

/// The GPU device nodes there are: a new one, or one gone, means asking again.
fn devices() -> Vec<String> {
    let mut d: Vec<String> = ["/dev/dri", "/dev"]
        .iter()
        .flat_map(|dir| std::fs::read_dir(dir).into_iter().flatten().flatten())
        .map(|e| e.path().display().to_string())
        .filter(|p| p.starts_with("/dev/dri/renderD") || p.starts_with("/dev/nvidia"))
        .collect();
    d.sort();
    d
}

/// ffmpeg's output for `args`, `-hide_banner` first.
fn ffmpeg_out(args: &[&str]) -> Result<String> {
    let out = Command::new("ffmpeg").arg("-hide_banner").args(args).stdin(Stdio::null()).output().context("running ffmpeg (needed for --video)")?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// What the cached answer must match to be used.
fn key() -> Result<String> {
    let version = ffmpeg_out(&["-version"])?.lines().next().unwrap_or_default().to_string();
    let path = find_in_path("ffmpeg").map(|p| p.display().to_string()).unwrap_or_default();
    Ok(format!("{path} | {version} | {}", devices().join(" ")))
}

/// An ffmpeg command run with the environment a recording gives it: libva's chatter off, and
/// out of reach of the terminal's Ctrl-C, which would end it before accucast has given it
/// the last frames ([`crate::interrupt`]).
pub fn ffmpeg() -> Command {
    let mut c = Command::new("ffmpeg");
    c.env("LIBVA_MESSAGING_LEVEL", "0");
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut c, 0);
    c
}

/// Try `e` on a short encode with a recording's arguments; why it failed, if it did.
fn attempt(e: &Encoder) -> Option<String> {
    let mut c = ffmpeg();
    c.args(["-hide_banner", "-loglevel", "error", "-nostdin"])
        .args(e.input_args())
        .args(["-f", "lavfi", "-i", "testsrc2=s=640x480:r=60000/1001", "-frames:v", "30"])
        .args(e.output_args(2, Quality::Standard))
        .args(["-f", "null", "-"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = match c.spawn() {
        Ok(c) => c,
        Err(err) => return Some(format!("running ffmpeg: {err}")),
    };
    // A driver that hangs counts as one that does not work.
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut err = String::new();
                if let Some(mut s) = child.stderr.take() {
                    let _ = std::io::Read::read_to_string(&mut s, &mut err);
                }
                return (!status.success()).then(|| first_error(&err, status));
            }
            Ok(None) if start.elapsed() > Duration::from_secs(20) => {
                let _ = child.kill();
                let _ = child.wait();
                return Some("no answer in 20 s".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(err) => return Some(format!("waiting for ffmpeg: {err}")),
        }
    }
}

/// The line of ffmpeg's stderr that says the most: its first, without the `[codec @ 0x...]`
/// prefix.
fn first_error(err: &str, status: std::process::ExitStatus) -> String {
    let line = err.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let line = match line.strip_prefix('[').and_then(|l| l.split_once("] ")) {
        Some((_, rest)) => rest,
        None => line,
    };
    if line.is_empty() { format!("ffmpeg failed ({status})") } else { line.to_string() }
}

/// Ask ffmpeg: what it has built in, and which hardware encoders work (tried together).
pub fn probe() -> Result<Probe> {
    let key = key()?;
    let listed: Vec<String> = ffmpeg_out(&["-encoders"])?
        .lines()
        .filter_map(|l| l.split_whitespace().nth(1).map(str::to_string))
        .collect();
    let has = |n: &str| listed.iter().any(|l| l == n);
    let render_nodes: Vec<String> = devices().into_iter().filter(|d| d.starts_with("/dev/dri/renderD")).collect();
    let mut candidates = Vec::new();
    for family in Family::ALL.into_iter().filter(|f| f.possible()) {
        for codec in Codec::ALL {
            let e = Encoder { family, codec, device: None };
            if !has(&e.name()) {
                continue;
            }
            if family == Family::Vaapi {
                candidates.extend(render_nodes.iter().map(|d| Encoder { device: Some(d.clone()), ..e.clone() }));
            } else {
                candidates.push(e);
            }
        }
    }
    let tried = std::thread::scope(|s| {
        let runs: Vec<_> = candidates.iter().map(|e| s.spawn(|| attempt(e))).collect();
        candidates.iter().zip(runs).map(|(e, r)| Tried { encoder: e.clone(), error: r.join().unwrap_or(Some("the probe panicked".into())) }).collect()
    });
    Ok(Probe {
        key,
        x264: has("libx264"),
        x264rgb: has("libx264rgb"),
        audio: AudioCodec::ALL.into_iter().filter(|a| has(a.encoder())).collect(),
        tried,
    })
}

/// Where the answer is kept.
fn cache_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "accucast").map(|d| d.cache_dir().join("encoders.toml"))
}

fn read_cache(path: &Path) -> Option<Probe> {
    toml::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn write_cache(path: &Path, p: &Probe) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, format!("# What accucast found the installed ffmpeg can encode with (accucast video-probe).\n{}", toml::to_string(p)?))?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Ask ffmpeg afresh and keep the answer.
pub fn probe_and_keep() -> Result<Probe> {
    let p = probe()?;
    if let Some(path) = cache_path()
        && let Err(e) = write_cache(&path, &p)
    {
        say!("video: keeping the encoders found in {}: {e:#}", path.display());
    }
    Ok(p)
}

/// The kept answer if it is still this host's and this ffmpeg's; else ask again.
pub fn cached() -> Result<Probe> {
    let key = key()?;
    if let Some(p) = cache_path().as_deref().and_then(read_cache)
        && p.key == key
    {
        return Ok(p);
    }
    say!("video: trying the hardware encoders ffmpeg has (once, while ffmpeg and the GPUs stay the same)");
    probe_and_keep()
}

/// `accucast video-probe`: what was found, as a table.
pub fn report(p: &Probe) -> String {
    use std::fmt::Write;
    let mut s = String::new();
    let yes = |b: bool| if b { "yes" } else { "no" };
    let _ = writeln!(s, "ffmpeg: {}", p.key);
    let _ = writeln!(s, "standard (libx264): {}   lossless (libx264rgb): {}", yes(p.x264), yes(p.x264rgb));
    let audio: Vec<_> = p.audio.iter().map(|a| format!("{a:?}").to_lowercase()).collect();
    let _ = writeln!(s, "sound: {}", audio.join(", "));
    if p.tried.is_empty() {
        let _ = writeln!(s, "hardware encoders: none in this ffmpeg for this OS");
    }
    for t in &p.tried {
        let _ = match &t.error {
            None => writeln!(s, "  works  {}", t.encoder.label()),
            Some(e) => writeln!(s, "  no     {:<34} {e}", t.encoder.label()),
        };
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(family: Family, codec: Codec) -> Encoder {
        Encoder { family, codec, device: None }
    }

    #[test]
    fn names_and_labels() {
        let e = Encoder { family: Family::Vaapi, codec: Codec::Hevc, device: Some("/dev/dri/renderD129".into()) };
        assert_eq!(e.name(), "hevc_vaapi");
        assert_eq!(e.label(), "hevc_vaapi:/dev/dri/renderD129");
        assert!(e.matches("hevc_vaapi"));
        assert!(e.matches("hevc_vaapi:/dev/dri/renderD129"));
        assert!(!e.matches("hevc_vaapi:/dev/dri/renderD128"));
        assert!(!e.matches("h264_vaapi"));
    }

    #[test]
    fn arguments() {
        let a = enc(Family::Vaapi, Codec::Av1).output_args(3, Quality::Standard).join(" ");
        assert_eq!(a, "-vf scale=iw*3:ih*3:flags=neighbor,format=nv12,hwupload -c:v av1_vaapi -rc_mode CQP -global_quality:v 100");
        let a = enc(Family::Nvenc, Codec::Hevc).output_args(1, Quality::High).join(" ");
        assert_eq!(a, "-vf format=nv12 -c:v hevc_nvenc -preset p5 -rc vbr -cq 18 -b:v 0 -tag:v hvc1");
        let a = enc(Family::Qsv, Codec::H264).output_args(1, Quality::Small).join(" ");
        assert_eq!(a, "-vf format=nv12,hwupload=extra_hw_frames=64 -c:v h264_qsv -global_quality:v 28");
        assert!(enc(Family::Nvenc, Codec::H264).input_args().is_empty());
    }

    fn probe_with(tried: Vec<Tried>) -> Probe {
        Probe { tried, ..Default::default() }
    }

    #[test]
    fn choosing() {
        let ok = |f, c| Tried { encoder: enc(f, c), error: None };
        let p = probe_with(vec![
            Tried { encoder: enc(Family::Nvenc, Codec::H264), error: Some("Cannot load libcuda.so.1".into()) },
            ok(Family::Vaapi, Codec::H264),
            ok(Family::Vaapi, Codec::Av1),
            ok(Family::Qsv, Codec::Av1),
        ]);
        assert_eq!(p.choose(None, None).unwrap(), enc(Family::Vaapi, Codec::H264));
        assert_eq!(p.choose(Some("auto"), Some(Codec::Av1)).unwrap(), enc(Family::Vaapi, Codec::Av1));
        assert_eq!(p.choose(Some("av1_qsv"), None).unwrap(), enc(Family::Qsv, Codec::Av1));
        assert!(p.choose(Some("av1_qsv"), Some(Codec::H264)).is_err());
        let e = p.choose(Some("h264_nvenc"), None).unwrap_err().to_string();
        assert!(e.contains("libcuda"), "{e}");
        assert!(p.choose(None, Some(Codec::Hevc)).is_err());
        assert!(p.choose(Some("hevc_amf"), None).is_err());
    }

    #[test]
    fn cache_round_trip() {
        let p = Probe {
            key: "k".into(),
            x264: true,
            x264rgb: true,
            audio: vec![AudioCodec::Aac, AudioCodec::Flac],
            tried: vec![
                Tried { encoder: Encoder { family: Family::Vaapi, codec: Codec::H264, device: Some("/dev/dri/renderD128".into()) }, error: None },
                Tried { encoder: enc(Family::Nvenc, Codec::Av1), error: Some("no".into()) },
            ],
        };
        let dir = std::env::temp_dir().join(format!("accucast-encoders-{}", std::process::id()));
        let path = dir.join("encoders.toml");
        write_cache(&path, &p).unwrap();
        assert_eq!(read_cache(&path), Some(p));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
