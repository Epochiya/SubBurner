//! Everything that talks to ffmpeg: finding it, reading tracks, choosing
//! settings, and running the encode with progress + automatic fallbacks.

use serde_json::Value;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

pub const VIDEO_EXTS: &[&str] = &[
    "mkv", "mp4", "m4v", "avi", "mov", "webm", "ts", "m2ts", "wmv", "flv",
];
const IMAGE_SUBS: &[&str] = &["hdmv_pgs_subtitle", "dvd_subtitle", "dvb_subtitle", "xsub"];

pub fn is_video(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| VIDEO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

// ---------------------------------------------------------------- tools

#[derive(Clone, Debug)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

fn exe(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

fn find_tool(name: &str) -> Option<PathBuf> {
    let file = exe(name);
    let mut dirs: Vec<PathBuf> = Vec::new();
    // 1. next to this program
    if let Ok(me) = std::env::current_exe() {
        if let Some(d) = me.parent() {
            dirs.push(d.to_path_buf());
            dirs.push(d.join("ffmpeg").join("bin"));
        }
    }
    // 2. PATH
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    // 3. common Windows install spots (winget installs aren't on PATH until a restart)
    if cfg!(windows) {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(local);
            let pk = local.join("Microsoft").join("WinGet").join("Packages");
            if let Ok(rd) = std::fs::read_dir(&pk) {
                for e in rd.flatten() {
                    if e.file_name().to_string_lossy().to_lowercase().contains("ffmpeg") {
                        if let Ok(inner) = std::fs::read_dir(e.path()) {
                            for i in inner.flatten() {
                                dirs.push(i.path().join("bin"));
                            }
                        }
                        dirs.push(e.path().join("bin"));
                    }
                }
            }
            dirs.push(local.join("Microsoft").join("WinGet").join("Links"));
        }
        if let Some(home) = std::env::var_os("USERPROFILE") {
            dirs.push(PathBuf::from(home).join("scoop").join("shims"));
        }
        dirs.push(PathBuf::from(r"C:\ProgramData\chocolatey\bin"));
        dirs.push(PathBuf::from(r"C:\ffmpeg\bin"));
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            dirs.push(PathBuf::from(pf).join("ffmpeg").join("bin"));
        }
    }
    dirs.into_iter().map(|d| d.join(&file)).find(|p| p.is_file())
}

pub fn find_tools() -> Option<Tools> {
    Some(Tools { ffmpeg: find_tool("ffmpeg")?, ffprobe: find_tool("ffprobe")? })
}

/// A Command that never flashes a console window on Windows.
fn quiet(program: &Path) -> Command {
    let mut c = Command::new(program);
    c.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

// ---------------------------------------------------------------- media info

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub n: usize, // index among tracks of the same kind (what ffmpeg calls a:N / s:N)
    pub codec: String,
    pub lang: String,
    pub title: String,
    pub default: bool,
    pub forced: bool,
    pub channels: u32,
}

impl Track {
    pub fn is_image(&self) -> bool {
        IMAGE_SUBS.contains(&self.codec.as_str())
    }
    pub fn label(&self) -> String {
        let mut s = format!("#{}", self.n + 1);
        if !self.lang.is_empty() && self.lang != "und" {
            s += &format!("  {}", lang_name(&self.lang));
        }
        if !self.title.is_empty() {
            s += &format!("  \"{}\"", self.title);
        }
        let codec = match self.codec.as_str() {
            "ass" | "ssa" => "styled text",
            "subrip" | "srt" | "mov_text" | "webvtt" | "text" => "text",
            "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "xsub" => "image",
            other => other,
        };
        s += &format!("  ({codec})");
        if self.channels > 0 {
            s += &format!(" {}ch", self.channels);
        }
        s
    }
}

fn lang_name(code: &str) -> String {
    match code {
        "eng" | "en" => "English",
        "jpn" | "ja" => "Japanese",
        "ara" | "ar" => "Arabic",
        "spa" | "es" => "Spanish",
        "fre" | "fra" | "fr" => "French",
        "ger" | "deu" | "de" => "German",
        "ita" | "it" => "Italian",
        "por" | "pt" => "Portuguese",
        "rus" | "ru" => "Russian",
        "chi" | "zho" | "zh" => "Chinese",
        "kor" | "ko" => "Korean",
        other => other,
    }
    .to_string()
}

#[derive(Clone, Debug)]
pub struct MediaInfo {
    pub duration: f64,
    pub vn: usize,
    pub vcodec: String,
    pub width: u32,
    pub height: u32,
    pub ten_bit: bool,
    pub audio: Vec<Track>,
    pub subs: Vec<Track>,
}

pub fn probe(tools: &Tools, path: &Path) -> Result<MediaInfo, String> {
    let out = quiet(&tools.ffprobe)
        .args(["-v", "error", "-show_streams", "-show_format", "-of", "json"])
        .arg(path)
        .output()
        .map_err(|e| format!("couldn't run ffprobe: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() { "not a readable video".into() } else { err });
    }
    let v: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    let mut info = MediaInfo {
        duration: 0.0,
        vn: 0,
        vcodec: String::new(),
        width: 0,
        height: 0,
        ten_bit: false,
        audio: vec![],
        subs: vec![],
    };
    let mut video_count = 0usize;
    let mut found_video = false;
    let mut vdur = 0.0f64;
    for s in v["streams"].as_array().cloned().unwrap_or_default() {
        let kind = s["codec_type"].as_str().unwrap_or("");
        let tag = |k: &str| -> String {
            s["tags"]
                .as_object()
                .and_then(|t| t.iter().find(|(key, _)| key.eq_ignore_ascii_case(k)).map(|(_, v)| v))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        let disp = |k: &str| s["disposition"][k].as_i64().unwrap_or(0) == 1;
        let codec = s["codec_name"].as_str().unwrap_or("").to_string();
        match kind {
            "video" => {
                if !found_video && !disp("attached_pic") {
                    found_video = true;
                    info.vn = video_count;
                    info.vcodec = codec;
                    info.width = s["width"].as_u64().unwrap_or(0) as u32;
                    info.height = s["height"].as_u64().unwrap_or(0) as u32;
                    let pf = s["pix_fmt"].as_str().unwrap_or("");
                    info.ten_bit = pf.contains("10") || pf.contains("12");
                    vdur = s["duration"].as_str().and_then(|d| d.parse().ok()).unwrap_or(0.0);
                }
                video_count += 1;
            }
            "audio" | "subtitle" => {
                let list = if kind == "audio" { &mut info.audio } else { &mut info.subs };
                list.push(Track {
                    n: list.len(),
                    codec,
                    lang: tag("language").to_lowercase(),
                    title: tag("title"),
                    default: disp("default"),
                    forced: disp("forced"),
                    channels: s["channels"].as_u64().unwrap_or(0) as u32,
                });
            }
            _ => {}
        }
    }
    if !found_video {
        return Err("no video stream found".into());
    }
    info.duration = v["format"]["duration"]
        .as_str()
        .and_then(|d| d.parse().ok())
        .filter(|d: &f64| *d > 0.0)
        .unwrap_or(vdur);
    Ok(info)
}

// ---------------------------------------------------------------- track choice

fn is_english(t: &Track) -> bool {
    let title = t.title.to_lowercase();
    matches!(t.lang.as_str(), "eng" | "en" | "en-us" | "en-gb") || title.contains("english") || title.contains("eng")
}

/// Best guess for "the normal subtitles": English, full dialogue, not signs/songs-only.
pub fn guess_sub(subs: &[Track]) -> Option<usize> {
    let score = |t: &Track| -> i32 {
        let title = t.title.to_lowercase();
        let mut s = 0;
        if is_english(t) { s += 20; }
        if ["full", "dialog", "subtitles"].iter().any(|w| title.contains(w)) { s += 6; }
        let words: Vec<&str> = title.split(|c: char| !c.is_alphanumeric() && c != '&').collect();
        let partial = ["sign", "song", "forced", "karaoke", "commentary"].iter().any(|w| title.contains(w));
        let whole = ["s&s", "sdh", "cc"].iter().any(|w| words.contains(w));
        if partial || whole || t.forced { s -= 12; }
        if t.default { s += 2; }
        if !t.is_image() { s += 1; } // styled text looks nicer and is faster
        s
    };
    subs.iter().max_by_key(|t| (score(t), -(t.n as i64))).map(|t| t.n)
}

/// Best guess for audio: Japanese if there is one (anime), else the default track, else the first.
pub fn guess_audio(audio: &[Track]) -> Option<usize> {
    audio
        .iter()
        .find(|t| matches!(t.lang.as_str(), "jpn" | "ja") || t.title.to_lowercase().contains("japanese"))
        .or_else(|| audio.iter().find(|t| t.default))
        .or_else(|| audio.first())
        .map(|t| t.n)
}

/// Apply a choice made on one episode to another episode of the same batch.
pub fn pick_matching(tracks: &[Track], reference: &Track, fallback: fn(&[Track]) -> Option<usize>) -> Option<usize> {
    if tracks.is_empty() {
        return None;
    }
    if let Some(t) = tracks
        .iter()
        .find(|t| t.lang == reference.lang && t.title == reference.title && t.codec == reference.codec)
    {
        return Some(t.n);
    }
    if let Some(t) = tracks.iter().find(|t| t.lang == reference.lang && t.title == reference.title) {
        return Some(t.n);
    }
    if reference.n < tracks.len() {
        return Some(reference.n);
    }
    fallback(tracks)
}

// ---------------------------------------------------------------- encoders

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoder {
    Nvenc,
    Qsv,
    Amf,
    X264,
}

/// How hard the encoder works on each frame. Quality setting (CQ) stays the same;
/// faster modes just make slightly bigger files for the same look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    Fastest,
    Fast,
    Best,
}

impl Speed {
    pub const ALL: [Speed; 3] = [Speed::Fastest, Speed::Fast, Speed::Best];
    pub fn label(self) -> &'static str {
        match self {
            Speed::Fastest => "Fastest",
            Speed::Fast => "Balanced",
            Speed::Best => "Best quality",
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Speed::Fastest => "max speed, files a bit bigger",
            Speed::Fast => "very fast, nearly identical files (recommended)",
            Speed::Best => "slowest, smallest files for the same look",
        }
    }
}

impl Encoder {
    pub const ALL: [Encoder; 4] = [Encoder::Nvenc, Encoder::Qsv, Encoder::Amf, Encoder::X264];
    pub fn label(self) -> &'static str {
        match self {
            Encoder::Nvenc => "NVIDIA GPU (NVENC) - fast",
            Encoder::Qsv => "Intel GPU (Quick Sync) - fast",
            Encoder::Amf => "AMD GPU (AMF) - fast",
            Encoder::X264 => "CPU (x264) - slow, works on any PC",
        }
    }
    pub fn short(self) -> &'static str {
        match self {
            Encoder::Nvenc => "NVENC",
            Encoder::Qsv => "Quick Sync",
            Encoder::Amf => "AMF",
            Encoder::X264 => "CPU x264",
        }
    }
    /// GPU decoder that pairs with this encoder (decode on the GPU = the CPU is free
    /// for drawing subtitles, which is the main reason this beats HandBrake's defaults).
    fn hwaccel(self) -> Option<&'static str> {
        match self {
            Encoder::Nvenc => Some("cuda"),
            _ if cfg!(windows) => Some("d3d11va"),
            _ => None,
        }
    }
    /// `tuned` = best quality-per-MB settings; untuned = bare minimum, for picky drivers.
    /// `kbps` = Some → aim for that video bitrate (size limit mode) instead of a quality level.
    fn args(self, q: u32, tuned: bool, speed: Speed, kbps: Option<u32>) -> Vec<String> {
        let q = q.to_string();
        let (b, maxr, buf) = match kbps {
            Some(k) => (format!("{k}k"), format!("{}k", k * 3 / 2), format!("{}k", k * 2)),
            None => (String::new(), String::new(), String::new()),
        };
        let (nv, qsv, amf, x264, look) = match speed {
            Speed::Fastest => ("p1", "veryfast", "speed", "superfast", "0"),
            Speed::Fast => ("p2", "faster", "speed", "veryfast", "0"),
            Speed::Best => ("p5", "medium", "balanced", "veryfast", "20"),
        };
        let mut a: Vec<&str> = match (self, kbps.is_some()) {
            (Encoder::Nvenc, false) => vec!["-c:v", "h264_nvenc", "-preset", nv, "-rc", "vbr", "-cq", &q, "-b:v", "0"],
            (Encoder::Nvenc, true) => vec!["-c:v", "h264_nvenc", "-preset", nv, "-rc", "vbr", "-b:v", &b, "-maxrate", &maxr, "-bufsize", &buf],
            (Encoder::Qsv, false) => vec!["-c:v", "h264_qsv", "-preset", qsv, "-global_quality", &q],
            (Encoder::Qsv, true) => vec!["-c:v", "h264_qsv", "-preset", qsv, "-b:v", &b, "-maxrate", &maxr, "-bufsize", &buf],
            (Encoder::Amf, false) => vec![
                "-c:v", "h264_amf", "-quality", amf, "-rc", "cqp", "-qp_i", &q, "-qp_p", &q, "-qp_b", &q,
            ],
            (Encoder::Amf, true) => vec!["-c:v", "h264_amf", "-quality", amf, "-rc", "vbr_peak", "-b:v", &b, "-maxrate", &maxr],
            (Encoder::X264, false) => vec!["-c:v", "libx264", "-preset", x264, "-crf", &q],
            (Encoder::X264, true) => vec!["-c:v", "libx264", "-preset", x264, "-b:v", &b, "-maxrate", &maxr, "-bufsize", &buf],
        };
        if tuned {
            a.extend(match self {
                // spatial AQ + B-frames: cleaner gradients/dark scenes at the same size.
                // Look-ahead only in "Best quality": it costs a lot of speed for a small gain.
                Encoder::Nvenc => {
                    let mut v = vec!["-tune", "hq", "-spatial-aq", "1", "-aq-strength", "8"];
                    if look != "0" {
                        v.extend(["-rc-lookahead", look]);
                    }
                    v.extend(["-bf", "3", "-profile:v", "high"]);
                    v
                }
                Encoder::Qsv => vec!["-look_ahead", "1", "-profile:v", "high"],
                Encoder::Amf => vec!["-profile:v", "high"],
                Encoder::X264 => vec!["-tune", "animation", "-profile:v", "high"],
            });
        }
        a.into_iter().map(String::from).collect()
    }
}

/// Which encoders actually work on this PC (tries a tiny test encode with each).
pub fn detect_encoders(tools: &Tools) -> Vec<Encoder> {
    Encoder::ALL
        .into_iter()
        .filter(|e| {
            if *e == Encoder::X264 {
                return true;
            }
            let mut c = quiet(&tools.ffmpeg);
            c.args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "color=black:s=640x360:d=0.2", "-pix_fmt", "yuv420p"])
                .args(e.args(23, false, Speed::Fast, None))
                .args(["-f", "null", "-"])
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            c.status().map(|s| s.success()).unwrap_or(false)
        })
        .collect()
}

// ---------------------------------------------------------------- the encode

#[derive(Clone, Debug)]
pub struct Job {
    pub src: PathBuf,
    pub out: PathBuf,
    pub info: MediaInfo,
    pub sub: Option<usize>,
    pub audio: Option<usize>,
    pub encoder: Encoder,
    pub quality: u32,
    pub speed: Speed,
    /// shrink to this height if the video is taller (720 = 720p)
    pub max_height: Option<u32>,
    /// keep the finished file under this many MB (Google Drive's direct links break above 100 MB)
    pub size_limit_mb: Option<u32>,
    /// worked out by `encode` from the size limit; leave None
    pub video_kbps: Option<u32>,
    /// for previews: start time + length in seconds
    pub clip: Option<(f64, f64)>,
}

fn esc(s: &str, chars: &str) -> String {
    let mut o = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        if chars.contains(c) {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

/// Escape a file path so it survives ffmpeg's filter syntax
/// (handles `C:`, brackets like `[DB]`, apostrophes, commas…).
pub fn filter_path(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    esc(&esc(&s, "\\':"), "\\'[],;")
}

/// One way of running the encode. The list of these is tried in order until one works.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Attempt {
    enc: Encoder,
    /// decode on the GPU
    hw: bool,
    /// best-quality encoder flags (off = bare minimum, for picky drivers)
    tuned: bool,
    /// NVIDIA only: keep frames on the GPU and do the 10-bit → 8-bit conversion there
    /// (scale_cuda), so the CPU only draws the subtitles. Biggest speed-up for 10-bit anime.
    gpu_fx: bool,
}

/// New (width, height) if the video should be shrunk, keeping the shape and even numbers.
fn target_size(job: &Job) -> Option<(u32, u32)> {
    let mh = job.max_height?;
    let (w, h) = (job.info.width, job.info.height);
    if h <= mh || w == 0 || h == 0 {
        return None;
    }
    let nw = ((w as f64 * mh as f64 / h as f64) / 2.0).round() as u32 * 2;
    Some((nw.max(2), mh / 2 * 2))
}

fn build_args(job: &Job, tmp_out: &Path, at: Attempt) -> Vec<OsString> {
    let Attempt { enc: encoder, hw, tuned, gpu_fx } = at;
    let mut a: Vec<OsString> = Vec::new();
    let mut push = |x: &str| a.push(x.into());
    for x in ["-hide_banner", "-nostdin", "-y", "-loglevel", "error", "-nostats", "-progress", "pipe:1"] {
        push(x);
    }
    if hw {
        if let Some(h) = encoder.hwaccel() {
            push("-hwaccel");
            push(h);
            if gpu_fx {
                push("-hwaccel_output_format");
                push("cuda");
            }
        }
    }
    if let Some((start, _)) = job.clip {
        push("-ss");
        push(&format!("{start:.3}"));
    }
    a.push("-i".into());
    a.push(job.src.clone().into_os_string());
    let mut push = |x: &str| a.push(x.into());
    if let Some((_, len)) = job.clip {
        push("-t");
        push(&format!("{len:.3}"));
    }

    let vn = job.info.vn;
    let sub = job.sub.and_then(|n| job.info.subs.get(n));
    match sub {
        Some(t) if t.is_image() => {
            // picture-based subs (Blu-ray PGS / DVD): overlay them
            push("-filter_complex");
            let scale = target_size(job).map(|(w, h)| format!(",scale={w}:{h}")).unwrap_or_default();
            push(&format!("[0:v:{vn}][0:s:{}]overlay=eof_action=pass{scale},format=yuv420p[v]", t.n));
            push("-map");
            push("[v]");
        }
        _ => {
            // 8-bit first (cheaper to draw on, and what every player/Drive expects), then subtitles
            // shrink before drawing subtitles, so they're drawn sharp at the new size
            let size = target_size(job);
            let mut chain = if gpu_fx {
                // convert (and resize) on the GPU; only download frames if the CPU has subtitles to draw
                let sc = match size {
                    Some((w, h)) => format!("scale_cuda=w={w}:h={h}:format=yuv420p"),
                    None => "scale_cuda=format=yuv420p".to_string(),
                };
                if sub.is_some() {
                    vec![sc, "hwdownload".into(), "format=yuv420p".into()]
                } else {
                    vec![sc]
                }
            } else {
                match size {
                    Some((w, h)) => vec![format!("scale={w}:{h}:flags=bicubic"), "format=yuv420p".to_string()],
                    None => vec!["format=yuv420p".to_string()],
                }
            };
            if let Some(t) = sub {
                let s = format!("subtitles=filename={}:si={}", filter_path(&job.src), t.n);
                match job.clip {
                    Some((start, _)) => {
                        // previews seek, so shift time back so the right lines show
                        chain.push(format!("setpts=PTS+{start:.3}/TB"));
                        chain.push(s);
                        chain.push("setpts=PTS-STARTPTS".into());
                    }
                    None => chain.push(s),
                }
            }
            push("-vf");
            push(&chain.join(","));
            push("-map");
            push(&format!("0:v:{vn}"));
        }
    }

    if let Some(at) = job.audio.and_then(|n| job.info.audio.get(n)) {
        push("-map");
        push(&format!("0:a:{}", at.n));
        if job.size_limit_mb.is_some() {
            for x in ["-c:a", "aac", "-b:a", "96k", "-ac", "2"] {
                push(x);
            }
        } else if at.codec == "aac" && at.channels <= 2 && job.clip.is_none() {
            // already Drive-friendly: copy it untouched (zero work, zero quality loss)
            push("-c:a");
            push("copy");
        } else {
            for x in ["-c:a", "aac", "-b:a", "192k", "-ac", "2"] {
                push(x);
            }
        }
    }
    for x in encoder.args(job.quality, tuned, job.speed, job.video_kbps) {
        a.push(x.into());
    }
    let mut push = |x: &str| a.push(x.into());
    if job.clip.is_none() {
        for x in ["-map_chapters", "0"] {
            push(x);
        }
    } else {
        for x in ["-map_chapters", "-1"] {
            push(x);
        }
    }
    for x in ["-map_metadata", "-1", "-max_muxing_queue_size", "4096", "-movflags", "+faststart", "-f", "mp4"] {
        push(x);
    }
    a.push(tmp_out.as_os_str().to_owned());
    a
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    pub frac: f32,
    /// e.g. "8.3x" as ffmpeg prints it
    pub speed: String,
    /// same, as a number (8.3)
    pub speed_x: f64,
    pub fps: f64,
    /// bytes written so far
    pub size: u64,
}

fn run_once(
    tools: &Tools,
    args: &[OsString],
    duration: f64,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<(), String> {
    let mut child = quiet(&tools.ffmpeg)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("couldn't start ffmpeg: {e}"))?;
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    let mut speed = String::new();
    let mut speed_x = 0.0f64;
    let mut fps = 0.0f64;
    let mut size = 0u64;
    let mut cancelled = false;
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            cancelled = true;
            break;
        }
        let (k, v) = line.split_once('=').unwrap_or((&line, ""));
        match k {
            "speed" => {
                speed = v.trim().to_string();
                if let Ok(x) = speed.trim_end_matches('x').trim().parse::<f64>() {
                    speed_x = x;
                }
            }
            "fps" => fps = v.trim().parse().unwrap_or(fps),
            "total_size" => size = v.trim().parse().unwrap_or(size),
            "out_time_us" | "out_time_ms" => {
                if let Ok(us) = v.trim().parse::<f64>() {
                    let frac = if duration > 0.0 { (us / 1e6 / duration).clamp(0.0, 1.0) as f32 } else { 0.0 };
                    on_progress(Progress { frac, speed: speed.clone(), speed_x, fps, size });
                }
            }
            _ => {}
        }
    }
    if cancel.load(Ordering::Relaxed) {
        let _ = child.kill();
        cancelled = true;
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let err = err_thread.join().unwrap_or_default();
    if cancelled {
        return Err("cancelled".into());
    }
    if status.success() {
        Ok(())
    } else {
        let tail: Vec<&str> = err.lines().filter(|l| !l.trim().is_empty()).collect();
        let tail = tail[tail.len().saturating_sub(3)..].join(" | ");
        Err(if tail.is_empty() { format!("ffmpeg exited with {status}") } else { tail })
    }
}

pub enum Outcome {
    Done { how: String },
    Cancelled,
    Failed(String),
}

/// Encode with automatic fallbacks:
/// GPU decode+GPU encode (tuned) → CPU decode → basic encoder settings → CPU x264.
pub const AUDIO_KBPS_SIZED: u32 = 96;

/// Video bitrate that makes a video of `secs` fit in `mb` megabytes (with a safety margin).
pub fn bitrate_for(mb: u32, secs: f64) -> u32 {
    if secs <= 0.0 {
        return 2000;
    }
    let total_kbps = mb as f64 * 8000.0 * 0.94 / secs; // 6% headroom for MP4 overhead + rate wobble
    (total_kbps - AUDIO_KBPS_SIZED as f64 - 4.0).max(120.0) as u32
}

/// Encode, and if there's a size limit make sure the file really ends up under it
/// (re-encodes with a lower bitrate if the encoder overshot).
pub fn encode(
    tools: &Tools,
    job: &Job,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(Progress),
    log: &mut dyn FnMut(String),
) -> Outcome {
    let Some(mb) = job.size_limit_mb else {
        return encode_once(tools, job, cancel, on_progress, log);
    };
    let mut job = job.clone();
    let mut kbps = bitrate_for(mb, job.info.duration);
    if let Some((w, h)) = target_size(&job) {
        log(format!("   resizing to {w}×{h}"));
    }
    for round in 0..3 {
        job.video_kbps = Some(kbps);
        log(format!("   aiming for under {mb} MB → video {kbps} kbps"));
        let out = encode_once(tools, &job, cancel, on_progress, log);
        let Outcome::Done { .. } = out else { return out };
        if job.clip.is_some() {
            return out; // previews are 20 seconds; nothing to check
        }
        let size = std::fs::metadata(&job.out).map(|m| m.len()).unwrap_or(0);
        let limit = mb as u64 * 1_000_000;
        if size <= limit || round == 2 {
            if size > limit {
                log(format!("   ⚠ still {:.1} MB after 3 tries", size as f64 / 1e6));
            }
            return out;
        }
        let ratio = limit as f64 / size as f64 * 0.95;
        kbps = ((kbps as f64) * ratio).max(100.0) as u32;
        log(format!("   came out {:.1} MB (over {mb} MB), redoing a bit smaller", size as f64 / 1e6));
    }
    unreachable!()
}

fn encode_once(
    tools: &Tools,
    job: &Job,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(Progress),
    log: &mut dyn FnMut(String),
) -> Outcome {
    let duration = job.clip.map(|c| c.1).unwrap_or(job.info.duration);
    let tmp = {
        let mut name = job.out.file_stem().unwrap_or_default().to_os_string();
        name.push(".partial.mp4");
        job.out.with_file_name(name)
    };
    let a = |enc, hw, tuned, gpu_fx| Attempt { enc, hw, tuned, gpu_fx };
    let image_subs = job.sub.and_then(|n| job.info.subs.get(n)).map(|t| t.is_image()).unwrap_or(false);
    // fastest/best first
    let mut attempts: Vec<Attempt> = Vec::new();
    if job.encoder == Encoder::Nvenc && !image_subs {
        attempts.push(a(job.encoder, true, true, true));
    }
    attempts.extend([
        a(job.encoder, true, true, false),
        a(job.encoder, true, false, false),
        a(job.encoder, false, true, false),
        a(job.encoder, false, false, false),
    ]);
    if job.encoder != Encoder::X264 {
        attempts.push(a(Encoder::X264, true, true, false));
        attempts.push(a(Encoder::X264, false, true, false));
    }
    attempts.retain(|t| !t.hw || t.enc.hwaccel().is_some());
    attempts.dedup();

    let mut last_err = String::new();
    let mut hw_broken = false;
    let mut first = true;
    for at in attempts.iter() {
        let (enc, hw, tuned) = (&at.enc, &at.hw, &at.tuned);
        if *hw && hw_broken {
            continue; // GPU decoding already failed once; don't waste time on it again
        }
        if !first {
            log(format!(
                "   retrying with {}{}{}",
                enc.short(),
                if *hw { " + GPU decode" } else { " + CPU decode" },
                if *tuned { "" } else { " (basic settings)" }
            ));
        } else if at.gpu_fx {
            log("   using NVENC + GPU decode + GPU color conversion".into());
        }
        first = false;
        let args = build_args(job, &tmp, *at);
        match run_once(tools, &args, duration, cancel, on_progress) {
            Ok(()) => {
                let _ = std::fs::remove_file(&job.out);
                if let Err(e) = std::fs::rename(&tmp, &job.out) {
                    return Outcome::Failed(format!("couldn't save the file: {e}"));
                }
                let how = format!(
                    "{} + {}{}",
                    enc.short(),
                    if *hw && enc.hwaccel().is_some() { "GPU decode" } else { "CPU decode" },
                    if at.gpu_fx { " + GPU convert" } else { "" }
                );
                return Outcome::Done { how };
            }
            Err(e) if e == "cancelled" => {
                let _ = std::fs::remove_file(&tmp);
                return Outcome::Cancelled;
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                log(format!("   ffmpeg: {e}"));
                if *hw && !at.gpu_fx && (e.contains("Hardware device") || e.contains("hwaccel") || e.contains("Device creation failed")) {
                    hw_broken = true;
                }
                last_err = e;
            }
        }
    }
    Outcome::Failed(last_err)
}

/// Where a finished file goes. Default: a "Subbed" folder next to the original.
pub fn output_path(src: &Path, out_dir: Option<&Path>) -> PathBuf {
    let dir = match out_dir {
        Some(d) => d.to_path_buf(),
        None => src.parent().unwrap_or(Path::new(".")).join("Subbed"),
    };
    let stem = src.file_stem().unwrap_or_default().to_string_lossy().to_string();
    let mut out = dir.join(format!("{stem}.mp4"));
    if out == src {
        out = dir.join(format!("{stem} (subbed).mp4"));
    }
    out
}

pub fn open_in_system(p: &Path) {
    #[cfg(windows)]
    {
        let _ = Command::new("explorer").arg(p).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(p).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = Command::new("xdg-open").arg(p).spawn();
    }
}

pub fn install_ffmpeg_window() {
    #[cfg(windows)]
    {
        let _ = Command::new("cmd")
            .args([
                "/c", "start", "Installing ffmpeg", "cmd", "/k",
                "winget install --id Gyan.FFmpeg -e --accept-source-agreements --accept-package-agreements && echo. && echo Done! Go back to SubBurner and click 'Check again'.",
            ])
            .spawn();
    }
}
