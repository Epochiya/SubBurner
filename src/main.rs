#![cfg_attr(windows, windows_subsystem = "windows")]

mod engine;

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, FontFamily, FontId, Id, Rect, RichText, Sense, Shape, Stroke,
    StrokeKind, Vec2,
};
use engine::*;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

// ---------------------------------------------------------------- palette

const BG: Color32 = Color32::from_rgb(13, 15, 20);
const PANEL: Color32 = Color32::from_rgb(19, 22, 29);
const CARD: Color32 = Color32::from_rgb(26, 30, 39);
const CARD_HOVER: Color32 = Color32::from_rgb(33, 38, 50);
const INPUT: Color32 = Color32::from_rgb(34, 39, 51);
const BORDER: Color32 = Color32::from_rgb(42, 48, 62);
const TRACK: Color32 = Color32::from_rgb(40, 45, 58);
const TEXT: Color32 = Color32::from_rgb(232, 235, 242);
const DIM: Color32 = Color32::from_rgb(140, 148, 165);
const FAINT: Color32 = Color32::from_rgb(92, 99, 115);
const ACCENT: Color32 = Color32::from_rgb(99, 132, 255);
const ACCENT_HI: Color32 = Color32::from_rgb(130, 158, 255);
const VIOLET: Color32 = Color32::from_rgb(160, 110, 255);
const GOOD: Color32 = Color32::from_rgb(62, 214, 145);
const BAD: Color32 = Color32::from_rgb(255, 107, 107);
const WARN: Color32 = Color32::from_rgb(255, 184, 76);

fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

// ---------------------------------------------------------------- state

#[derive(Clone, PartialEq)]
enum Status {
    Reading,
    Ready,
    Unreadable(String),
    Queued,
    Encoding(Progress),
    Done { out: String, secs: f64, size: u64, how: String },
    Skipped,
    Failed(String),
    Cancelled,
}

impl Status {
    fn pill(&self, no_tools: bool) -> (String, Color32) {
        match self {
            Status::Reading if no_tools => ("needs ffmpeg".into(), WARN),
            Status::Reading => ("reading".into(), DIM),
            Status::Ready => ("ready".into(), DIM),
            Status::Unreadable(_) => ("can't read".into(), BAD),
            Status::Queued => ("waiting".into(), DIM),
            Status::Encoding(_) => ("burning".into(), ACCENT_HI),
            Status::Done { .. } => ("done".into(), GOOD),
            Status::Skipped => ("skipped".into(), DIM),
            Status::Failed(_) => ("failed".into(), BAD),
            Status::Cancelled => ("cancelled".into(), WARN),
        }
    }
    /// counts as "finished" for the overall progress
    fn finished(&self) -> bool {
        matches!(self, Status::Done { .. } | Status::Skipped | Status::Failed(_))
    }
}

struct Entry {
    path: PathBuf,
    info: Option<MediaInfo>,
    status: Status,
    in_run: bool,
}

enum Msg {
    Tools(Option<Tools>),
    Encoders(Vec<Encoder>),
    Probed(PathBuf, Result<MediaInfo, String>),
    Status(PathBuf, Status),
    Log(String),
    Finished { ok: usize, failed: usize, skipped: usize, cancelled: bool, secs: f64 },
    PreviewProgress(Progress),
    PreviewDone(Result<PathBuf, String>),
}

#[derive(Clone)]
struct Sender {
    tx: mpsc::Sender<Msg>,
    ctx: egui::Context,
}
impl Sender {
    fn send(&self, m: Msg) {
        let _ = self.tx.send(m);
        self.ctx.request_repaint();
    }
}

#[derive(Clone)]
struct Summary {
    ok: usize,
    failed: usize,
    skipped: usize,
    cancelled: bool,
    secs: f64,
    media_secs: f64,
    out_bytes: u64,
}

struct App {
    tx: Sender,
    rx: mpsc::Receiver<Msg>,
    tools: Option<Tools>,
    looking_for_tools: bool,
    encoders: Vec<Encoder>,
    detecting: bool,
    encoder: Encoder,
    speed: Speed,
    quality: u32,
    parallel: usize,
    size_on: bool,
    size_mb: u32,
    max_height: Option<u32>,
    files: Vec<Entry>,
    selected: Option<usize>,
    ref_path: Option<PathBuf>,
    sub_choice: Option<usize>,
    audio_choice: Option<usize>,
    out_dir: Option<PathBuf>,
    skip_existing: bool,
    running: bool,
    run_started: Option<Instant>,
    previewing: bool,
    preview_prog: Option<Progress>,
    cancel: Arc<AtomicBool>,
    log: Vec<String>,
    last_out: Option<PathBuf>,
    banner: Option<(Color32, String, f64)>,
    summary: Option<Summary>,
    /// real-time multiple measured on the last run (for time estimates)
    last_speed_x: f64,
    celebrate_at: Option<f64>,
    /// combined speed samples (for the live graph in the Speed card)
    speed_hist: VecDeque<f32>,
    last_sample: f64,
    title: String,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_style(&cc.egui_ctx);
        let (tx, rx) = mpsc::channel();
        let tx = Sender { tx, ctx: cc.egui_ctx.clone() };
        let mut app = App {
            tx,
            rx,
            tools: None,
            looking_for_tools: false,
            encoders: vec![],
            detecting: false,
            encoder: Encoder::Nvenc,
            speed: Speed::Fast,
            quality: 23,
            parallel: 2,
            size_on: false,
            size_mb: 100,
            max_height: None,
            files: vec![],
            selected: None,
            ref_path: None,
            sub_choice: None,
            audio_choice: None,
            out_dir: None,
            skip_existing: true,
            running: false,
            run_started: None,
            previewing: false,
            preview_prog: None,
            cancel: Arc::new(AtomicBool::new(false)),
            log: vec![],
            last_out: None,
            banner: None,
            summary: None,
            last_speed_x: 0.0,
            celebrate_at: None,
            speed_hist: VecDeque::new(),
            last_sample: 0.0,
            title: String::new(),
        };
        app.load_settings();
        app.look_for_tools();
        let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
        if !args.is_empty() {
            app.add_paths(args);
        }
        app
    }

    // ---------------------------------------------------------- settings file

    fn settings_path() -> Option<PathBuf> {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("SubBurner").join("settings.txt"))
    }

    fn load_settings(&mut self) {
        let Some(p) = Self::settings_path() else { return };
        let Ok(s) = std::fs::read_to_string(p) else { return };
        for line in s.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            match k.trim() {
                "speed" => {
                    self.speed = match v.trim() {
                        "fastest" => Speed::Fastest,
                        "best" => Speed::Best,
                        _ => Speed::Fast,
                    }
                }
                "quality" => self.quality = v.trim().parse::<u32>().unwrap_or(23).clamp(16, 32),
                "parallel" => self.parallel = v.trim().parse::<usize>().unwrap_or(2).clamp(1, 3),
                "skip" => self.skip_existing = v.trim() != "0",
                "size_on" => self.size_on = v.trim() == "1",
                "size_mb" => self.size_mb = v.trim().parse::<u32>().unwrap_or(100).clamp(10, 50_000),
                "max_height" => self.max_height = v.trim().parse::<u32>().ok().filter(|h| *h > 0),
                "speed_x" => self.last_speed_x = v.trim().parse().unwrap_or(0.0),
                "out_dir" if !v.trim().is_empty() => self.out_dir = Some(PathBuf::from(v.trim())),
                _ => {}
            }
        }
    }

    fn save_settings(&self) {
        let Some(p) = Self::settings_path() else { return };
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let speed = match self.speed {
            Speed::Fastest => "fastest",
            Speed::Fast => "fast",
            Speed::Best => "best",
        };
        let s = format!(
            "speed={speed}\nquality={}\nparallel={}\nskip={}\nspeed_x={:.3}\nout_dir={}\nsize_on={}\nsize_mb={}\nmax_height={}\n",
            self.quality,
            self.parallel,
            self.skip_existing as u8,
            self.last_speed_x,
            self.out_dir.as_ref().map(|d| d.to_string_lossy().to_string()).unwrap_or_default(),
            self.size_on as u8,
            self.size_mb,
            self.max_height.unwrap_or(0)
        );
        let _ = std::fs::write(p, s);
    }

    fn look_for_tools(&mut self) {
        self.looking_for_tools = true;
        self.detecting = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let tools = find_tools();
            tx.send(Msg::Tools(tools.clone()));
            let enc = tools.as_ref().map(detect_encoders).unwrap_or_default();
            tx.send(Msg::Encoders(enc));
        });
    }

    fn log(&mut self, s: impl Into<String>) {
        self.log.push(s.into());
        if self.log.len() > 500 {
            self.log.drain(..100);
        }
    }

    fn set_banner(&mut self, ctx: &egui::Context, col: Color32, msg: impl Into<String>) {
        self.banner = Some((col, msg.into(), ctx.input(|i| i.time)));
    }

    fn workers(&self) -> usize {
        if self.encoder == Encoder::X264 {
            1 // x264 already uses every CPU core
        } else {
            self.parallel
        }
    }

    // ---------------------------------------------------------- files

    fn add_paths(&mut self, paths: Vec<PathBuf>) {
        let mut new: Vec<PathBuf> = Vec::new();
        for p in paths {
            if p.is_dir() {
                if let Ok(rd) = std::fs::read_dir(&p) {
                    new.extend(rd.flatten().map(|e| e.path()).filter(|p| p.is_file() && is_video(p)));
                }
            } else if p.is_file() && is_video(&p) {
                new.push(p);
            }
        }
        new.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
        let mut added = 0;
        for p in new {
            if p.file_stem().map(|s| s.to_string_lossy().ends_with(".partial")).unwrap_or(false) {
                continue;
            }
            if self.files.iter().any(|e| e.path == p) {
                continue;
            }
            self.files.push(Entry { path: p, info: None, status: Status::Reading, in_run: false });
            added += 1;
        }
        let ctx = self.tx.ctx.clone();
        if added == 0 {
            self.set_banner(&ctx, WARN, "No new video files found there.");
        } else {
            self.banner = None;
            self.summary = None;
        }
        self.probe_pending();
    }

    fn probe_pending(&mut self) {
        let Some(tools) = self.tools.clone() else { return };
        let todo: Vec<PathBuf> = self
            .files
            .iter()
            .filter(|e| e.info.is_none() && e.status == Status::Reading)
            .map(|e| e.path.clone())
            .collect();
        if todo.is_empty() {
            return;
        }
        // read a few at once: ffprobe is quick but a big folder adds up
        let todo = Arc::new(Mutex::new(VecDeque::from(todo)));
        for _ in 0..4 {
            let (tx, tools, todo) = (self.tx.clone(), tools.clone(), todo.clone());
            std::thread::spawn(move || loop {
                let next = todo.lock().unwrap().pop_front();
                let Some(p) = next else { break };
                let r = probe(&tools, &p);
                tx.send(Msg::Probed(p, r));
            });
        }
    }

    fn reference(&self) -> Option<(&Path, &MediaInfo)> {
        fn pick(e: &Entry) -> Option<(&Path, &MediaInfo)> {
            e.info.as_ref().map(|i| (e.path.as_path(), i))
        }
        self.selected
            .and_then(|i| self.files.get(i))
            .and_then(pick)
            .or_else(|| self.files.iter().find_map(pick))
    }

    fn sync_reference(&mut self) {
        let (path, guess) = match self.reference() {
            Some((p, i)) => (Some(p.to_path_buf()), Some((guess_sub(&i.subs), guess_audio(&i.audio)))),
            None => (None, None),
        };
        if path != self.ref_path {
            self.ref_path = path;
            if let Some((s, a)) = guess {
                self.sub_choice = s;
                self.audio_choice = a;
            }
        }
    }

    // ---------------------------------------------------------- run

    fn start(&mut self) {
        let Some(tools) = self.tools.clone() else { return };
        let Some((_, rinfo)) = self.reference() else { return };
        let sub_ref = self.sub_choice.and_then(|n| rinfo.subs.get(n).cloned());
        let audio_ref = self.audio_choice.and_then(|n| rinfo.audio.get(n).cloned());
        let jobs: Vec<(PathBuf, MediaInfo)> = self
            .files
            .iter()
            .filter(|e| !matches!(e.status, Status::Done { .. }))
            .filter_map(|e| e.info.clone().map(|i| (e.path.clone(), i)))
            .collect();
        let ctx = self.tx.ctx.clone();
        if jobs.is_empty() {
            self.set_banner(&ctx, WARN, "Nothing left to do: everything in the list is done.");
            return;
        }
        for e in self.files.iter_mut() {
            e.in_run = jobs.iter().any(|(p, _)| *p == e.path);
            if e.in_run {
                e.status = Status::Queued;
            }
        }
        self.running = true;
        self.run_started = Some(Instant::now());
        self.banner = None;
        self.summary = None;
        self.celebrate_at = None;
        self.speed_hist.clear();
        self.cancel.store(false, Ordering::Relaxed);
        self.save_settings();
        let (encoder, quality, speed, out_dir, skip) =
            (self.encoder, self.quality, self.speed, self.out_dir.clone(), self.skip_existing);
        let (max_height, size_limit_mb) = (self.max_height, self.size_on.then_some(self.size_mb));
        let workers = self.workers().min(jobs.len()).max(1);
        self.log(format!(
            "── Starting {} video(s) · {} · {} · {} at once ──",
            jobs.len(),
            encoder.short(),
            speed.label(),
            workers
        ));
        if sub_ref.is_none() {
            self.log("   (no subtitle track chosen, videos will just be converted)");
        }
        self.last_out = jobs.first().map(|(p, _)| output_path(p, out_dir.as_deref()).parent().unwrap().to_path_buf());

        let queue = Arc::new(Mutex::new(jobs.into_iter().collect::<VecDeque<_>>()));
        let counts = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0)]); // ok, failed, skipped
        let (tx, cancel) = (self.tx.clone(), self.cancel.clone());
        std::thread::spawn(move || {
            let t0 = Instant::now();
            let mut handles = Vec::new();
            for _ in 0..workers {
                let (tx, cancel, queue, counts, tools) =
                    (tx.clone(), cancel.clone(), queue.clone(), counts.clone(), tools.clone());
                let (sub_ref, audio_ref, out_dir) = (sub_ref.clone(), audio_ref.clone(), out_dir.clone());
                handles.push(std::thread::spawn(move || loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let next = queue.lock().unwrap().pop_front();
                    let Some((path, info)) = next else { break };
                    let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
                    let sub = sub_ref.as_ref().and_then(|r| pick_matching(&info.subs, r, guess_sub));
                    let audio = audio_ref.as_ref().and_then(|r| pick_matching(&info.audio, r, guess_audio));
                    let out = output_path(&path, out_dir.as_deref());
                    if skip && out.exists() {
                        counts[2].fetch_add(1, Ordering::Relaxed);
                        tx.send(Msg::Status(path.clone(), Status::Skipped));
                        tx.send(Msg::Log(format!("↷ {name}: already done, skipped")));
                        continue;
                    }
                    if let Some(d) = out.parent() {
                        if let Err(e) = std::fs::create_dir_all(d) {
                            counts[1].fetch_add(1, Ordering::Relaxed);
                            tx.send(Msg::Status(path.clone(), Status::Failed(e.to_string())));
                            tx.send(Msg::Log(format!("✖ {name}: can't create output folder: {e}")));
                            continue;
                        }
                    }
                    tx.send(Msg::Log(format!(
                        "▶ {name}\n   subtitles: {}   |   audio: {}",
                        sub.and_then(|n| info.subs.get(n)).map(|t| t.label()).unwrap_or("none".into()),
                        audio.and_then(|n| info.audio.get(n)).map(|t| t.label()).unwrap_or("none".into()),
                    )));
                    if sub_ref.is_some() && sub.is_none() {
                        tx.send(Msg::Log("   ⚠ this video has no subtitle tracks".into()));
                    }
                    tx.send(Msg::Status(path.clone(), Status::Encoding(Progress::default())));
                    let job = Job {
                        src: path.clone(),
                        out: out.clone(),
                        info: info.clone(),
                        sub,
                        audio,
                        encoder,
                        quality,
                        speed,
                        max_height,
                        size_limit_mb,
                        video_kbps: None,
                        clip: None,
                    };
                    let started = Instant::now();
                    let (tx2, p2) = (tx.clone(), path.clone());
                    let mut last_sent = Instant::now() - std::time::Duration::from_secs(1);
                    let mut on_progress = move |p: Progress| {
                        // ffmpeg reports twice a second; don't flood the UI anyway
                        if last_sent.elapsed().as_millis() >= 150 || p.frac >= 1.0 {
                            last_sent = Instant::now();
                            tx2.send(Msg::Status(p2.clone(), Status::Encoding(p)));
                        }
                    };
                    let tx3 = tx.clone();
                    let mut log = move |s: String| tx3.send(Msg::Log(s));
                    match encode(&tools, &job, &cancel, &mut on_progress, &mut log) {
                        Outcome::Done { how } => {
                            counts[0].fetch_add(1, Ordering::Relaxed);
                            let secs = started.elapsed().as_secs_f64();
                            let speed = if secs > 0.0 { info.duration / secs } else { 0.0 };
                            let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
                            tx.send(Msg::Log(format!(
                                "✔ {name}: {}  ({speed:.1}× real-time, {}, {how})",
                                fmt_time(secs),
                                fmt_size(size)
                            )));
                            tx.send(Msg::Status(
                                path.clone(),
                                Status::Done { out: out.to_string_lossy().into(), secs, size, how },
                            ));
                        }
                        Outcome::Cancelled => {
                            tx.send(Msg::Status(path.clone(), Status::Cancelled));
                            break;
                        }
                        Outcome::Failed(e) => {
                            counts[1].fetch_add(1, Ordering::Relaxed);
                            tx.send(Msg::Log(format!("✖ {name} failed: {e}")));
                            tx.send(Msg::Status(path.clone(), Status::Failed(e)));
                        }
                    }
                }));
            }
            for h in handles {
                let _ = h.join();
            }
            for (p, _) in queue.lock().unwrap().drain(..) {
                tx.send(Msg::Status(p, Status::Cancelled));
            }
            tx.send(Msg::Finished {
                ok: counts[0].load(Ordering::Relaxed),
                failed: counts[1].load(Ordering::Relaxed),
                skipped: counts[2].load(Ordering::Relaxed),
                cancelled: cancel.load(Ordering::Relaxed),
                secs: t0.elapsed().as_secs_f64(),
            });
        });
    }

    fn preview(&mut self) {
        let Some(tools) = self.tools.clone() else { return };
        let Some((path, info)) = self.reference().map(|(p, i)| (p.to_path_buf(), i.clone())) else { return };
        let dur = info.duration;
        let len = 20.0f64.min(if dur > 0.0 { dur } else { 20.0 });
        let start = if dur > 60.0 { dur * 0.4 } else { 0.0 };
        let tmp = std::env::temp_dir();
        if let Ok(rd) = std::fs::read_dir(&tmp) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().starts_with("SubBurner-preview-") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let out = tmp.join(format!("SubBurner-preview-{stamp}.mp4"));
        let job = Job {
            src: path.clone(),
            out: out.clone(),
            info,
            sub: self.sub_choice,
            audio: self.audio_choice,
            encoder: self.encoder,
            quality: self.quality,
            speed: self.speed,
            max_height: self.max_height,
            size_limit_mb: self.size_on.then_some(self.size_mb),
            video_kbps: None,
            clip: Some((start, len)),
        };
        self.previewing = true;
        self.preview_prog = Some(Progress::default());
        self.banner = None;
        self.cancel.store(false, Ordering::Relaxed);
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        self.log(format!("▶ Preview: 20 sec of {name} from {}", fmt_time(start)));
        let (tx, cancel) = (self.tx.clone(), self.cancel.clone());
        std::thread::spawn(move || {
            let tx2 = tx.clone();
            let mut on_progress = move |p: Progress| tx2.send(Msg::PreviewProgress(p));
            let tx3 = tx.clone();
            let mut log = move |s: String| tx3.send(Msg::Log(s));
            let r = match encode(&tools, &job, &cancel, &mut on_progress, &mut log) {
                Outcome::Done { .. } => Ok(out),
                Outcome::Cancelled => Err("cancelled".into()),
                Outcome::Failed(e) => Err(e),
            };
            tx.send(Msg::PreviewDone(r));
        });
    }

    fn handle_messages(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Tools(t) => {
                    self.looking_for_tools = false;
                    self.tools = t;
                    if self.tools.is_some() {
                        for e in self.files.iter_mut() {
                            if e.info.is_none() {
                                e.status = Status::Reading;
                            }
                        }
                        self.probe_pending();
                    } else {
                        self.detecting = false;
                    }
                }
                Msg::Encoders(list) => {
                    self.detecting = false;
                    if !list.is_empty() {
                        if !list.contains(&self.encoder) {
                            self.encoder = list[0];
                        }
                        self.log(format!(
                            "Encoders available on this PC: {}",
                            list.iter().map(|e| e.short()).collect::<Vec<_>>().join(", ")
                        ));
                    }
                    self.encoders = list;
                }
                Msg::Probed(p, r) => {
                    if let Some(e) = self.files.iter_mut().find(|e| e.path == p) {
                        match r {
                            Ok(i) => {
                                e.info = Some(i);
                                e.status = Status::Ready;
                            }
                            Err(err) => e.status = Status::Unreadable(err),
                        }
                    }
                }
                Msg::Status(p, s) => {
                    if let Some(e) = self.files.iter_mut().find(|e| e.path == p) {
                        e.status = s;
                    }
                }
                Msg::Log(s) => {
                    for l in s.lines() {
                        self.log(l.to_string());
                    }
                }
                Msg::PreviewProgress(p) => self.preview_prog = Some(p),
                Msg::Finished { ok, failed, skipped, cancelled, secs } => {
                    self.running = false;
                    let media_secs: f64 = self
                        .files
                        .iter()
                        .filter(|e| e.in_run && matches!(e.status, Status::Done { .. }))
                        .filter_map(|e| e.info.as_ref().map(|i| i.duration))
                        .sum();
                    let out_bytes: u64 = self
                        .files
                        .iter()
                        .filter(|e| e.in_run)
                        .map(|e| if let Status::Done { size, .. } = e.status { size } else { 0 })
                        .sum();
                    if ok > 0 && secs > 1.0 {
                        self.last_speed_x = media_secs / secs;
                        self.save_settings();
                    }
                    self.summary = Some(Summary { ok, failed, skipped, cancelled, secs, media_secs, out_bytes });
                    let (col, msg) = if cancelled {
                        (WARN, format!("Stopped. {ok} video(s) finished before you cancelled."))
                    } else if failed > 0 {
                        (BAD, format!("{ok} done, {failed} failed. Open the log to see why."))
                    } else if ok == 0 && skipped > 0 {
                        (GOOD, "Everything was already converted.".to_string())
                    } else {
                        (GOOD, format!("All done! {ok} video(s) in {}, ready for Google Drive.", fmt_time(secs)))
                    };
                    if !cancelled && failed == 0 && ok > 0 {
                        self.celebrate_at = Some(ctx.input(|i| i.time));
                    }
                    self.log(format!("── {msg} ──"));
                    self.set_banner(ctx, col, msg);
                }
                Msg::PreviewDone(r) => {
                    self.previewing = false;
                    self.preview_prog = None;
                    match r {
                        Ok(p) => {
                            self.log("✔ Preview ready, opening it in your video player");
                            open_in_system(&p);
                        }
                        Err(e) if e == "cancelled" => {}
                        Err(e) => {
                            self.log(format!("✖ Preview failed: {e}"));
                            self.set_banner(ctx, BAD, "Preview failed. Open the log to see why.");
                        }
                    }
                }
            }
        }
    }

    // ---------------------------------------------------------- numbers

    /// (overall fraction, combined speed ×, combined fps, bytes written, media seconds left)
    fn live_numbers(&self) -> (f32, f64, f64, u64, f64) {
        let mut total = 0.0;
        let mut done = 0.0;
        let (mut sx, mut fps, mut bytes, mut left) = (0.0, 0.0, 0u64, 0.0);
        for e in self.files.iter().filter(|e| e.in_run) {
            let d = e.info.as_ref().map(|i| i.duration).unwrap_or(0.0).max(1.0);
            total += d;
            match &e.status {
                s if s.finished() => {
                    done += d;
                    if let Status::Done { size, .. } = s {
                        bytes += size;
                    }
                }
                Status::Encoding(p) => {
                    done += d * p.frac as f64;
                    left += d * (1.0 - p.frac as f64);
                    sx += p.speed_x;
                    fps += p.fps;
                    bytes += p.size;
                }
                Status::Queued => left += d,
                _ => {}
            }
        }
        let frac = if total > 0.0 { (done / total) as f32 } else { 0.0 };
        (frac, sx, fps, bytes, left)
    }

    // ---------------------------------------------------------- UI pieces

    fn ui_header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
            let busy = ui.ctx().animate_bool_with_time(Id::new("logo_busy"), self.running || self.previewing, 0.4);
            if busy > 0.0 {
                let t = ui.input(|i| i.time) as f32;
                let p = ui.painter();
                p.rect_filled(r.expand(5.0 + 2.0 * (t * 3.0).sin()), 15.0, ACCENT.gamma_multiply(0.12 * busy));
                arc(p, r.center(), 26.0, t * 3.0, 1.8, Stroke::new(2.5, ACCENT_HI.gamma_multiply(busy)));
                arc(p, r.center(), 26.0, t * 3.0 + std::f32::consts::PI, 1.0, Stroke::new(2.5, VIOLET.gamma_multiply(busy)));
            }
            paint_logo(ui.painter(), r);
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.add_space(1.0);
                ui.label(RichText::new("SubBurner").font(bold(22.0)).color(TEXT));
                ui.label(RichText::new("Burn subtitles into your episodes so they show on Google Drive").size(13.0).color(DIM));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (txt, col, pulse) = if self.looking_for_tools || self.detecting {
                    ("Checking your PC…".to_string(), WARN, true)
                } else if self.tools.is_none() {
                    ("ffmpeg missing".to_string(), BAD, false)
                } else {
                    let gpu = if self.encoder == Encoder::X264 { "CPU" } else { "GPU" };
                    (format!("{} ready · {gpu}", self.encoder.short()), GOOD, self.running)
                };
                chip(ui, &txt, col, pulse);
            });
        });
    }

    fn ui_stats(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // (label, value, animated number for count-up, sub text, color)
        let mut cards: Vec<(String, String, String, Color32)> = Vec::new();
        let mut ring: Option<f32> = None; // progress ring drawn in card 0
        let mut graph = false; // speed graph drawn in card 1
        let anim = |key: &str, v: f64| -> f64 { ctx.animate_value_with_time(Id::new(("stat", key)), v as f32, 0.45) as f64 };

        if self.running {
            let (frac, sx, fps, bytes, left) = self.live_numbers();
            let n_run = self.files.iter().filter(|e| e.in_run).count();
            let n_done = self.files.iter().filter(|e| e.in_run && e.status.finished()).count();
            let pct = anim("pct", frac as f64 * 100.0);
            ring = Some(frac);
            graph = true;
            let now = ctx.input(|i| i.time);
            if now - self.last_sample > 0.35 {
                self.last_sample = now;
                self.speed_hist.push_back(sx as f32);
                if self.speed_hist.len() > 80 {
                    self.speed_hist.pop_front();
                }
            }
            let elapsed = self.run_started.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
            let eta = if sx > 0.05 { Some(left / sx) } else { None };
            cards.push(("PROGRESS".into(), format!("{pct:.0}%"), format!("{n_done} of {n_run} videos"), ACCENT_HI));
            cards.push((
                "SPEED".into(),
                if sx > 0.0 { format!("{:.1}×", anim("sx", sx)) } else { "…".into() },
                if fps > 0.0 { format!("{:.0} frames / sec", anim("fps", fps)) } else { "warming up".into() },
                VIOLET,
            ));
            cards.push((
                "TIME LEFT".into(),
                eta.map(fmt_clock).unwrap_or("…".into()),
                format!("elapsed {}", fmt_clock(elapsed)),
                GOOD,
            ));
            cards.push(("WRITTEN".into(), fmt_size(anim("bytes", bytes as f64) as u64), "output so far".into(), WARN));
        } else if let Some(s) = self.summary.clone() {
            let avg = if s.secs > 0.0 { s.media_secs / s.secs } else { 0.0 };
            cards.push((
                "FINISHED".into(),
                format!("{:.0}", anim("ok", s.ok as f64)),
                if s.failed > 0 {
                    format!("{} failed", s.failed)
                } else if s.skipped > 0 {
                    format!("{} skipped", s.skipped)
                } else if s.cancelled {
                    "cancelled".into()
                } else {
                    "no errors".into()
                },
                if s.failed > 0 { BAD } else { GOOD },
            ));
            cards.push(("AVG SPEED".into(), format!("{:.1}×", anim("avg", avg)), "faster than real-time".into(), VIOLET));
            cards.push(("TOTAL TIME".into(), fmt_clock(s.secs), format!("for {} of video", fmt_time(s.media_secs)), ACCENT_HI));
            cards.push(("OUTPUT".into(), fmt_size(anim("out", s.out_bytes as f64) as u64), "ready to upload".into(), WARN));
        } else {
            let ready: Vec<&Entry> = self.files.iter().filter(|e| e.info.is_some()).collect();
            let todo: Vec<&&Entry> = ready.iter().filter(|e| !matches!(e.status, Status::Done { .. })).collect();
            let length: f64 = todo.iter().filter_map(|e| e.info.as_ref().map(|i| i.duration)).sum();
            cards.push((
                "VIDEOS".into(),
                format!("{:.0}", anim("n", self.files.len() as f64)),
                if self.files.is_empty() { "drop some in".into() } else { format!("{} ready", ready.len()) },
                ACCENT_HI,
            ));
            cards.push(("LENGTH".into(), if length > 0.0 { fmt_time(length) } else { "-".into() }, "of video to burn".into(), VIOLET));
            let est = if self.last_speed_x > 0.1 && length > 0.0 {
                // more videos at once ≈ more throughput, but not perfectly
                Some(length / self.last_speed_x)
            } else {
                None
            };
            cards.push((
                "ESTIMATE".into(),
                est.map(fmt_clock).unwrap_or("-".into()),
                if est.is_some() { format!("at last run's {:.1}×", self.last_speed_x) } else { "measured on first run".into() },
                GOOD,
            ));
            cards.push((
                "MODE".into(),
                self.speed.label().to_string(),
                if self.size_on {
                    format!("{} · {} at once · under {} MB", self.encoder.short(), self.workers(), self.size_mb)
                } else {
                    format!("{} · {} at once", self.encoder.short(), self.workers())
                },
                WARN,
            ));
        }

        let gap = 10.0;
        let w = ((ui.available_width() - gap * 3.0) / 4.0).max(60.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (ci, (label, value, sub, col)) in cards.into_iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(vec2(w, 92.0), Sense::hover());
                let hov = ctx.animate_bool_with_time(resp.id, resp.hovered(), 0.15);
                let p = ui.painter();
                let rect = rect.translate(vec2(0.0, -2.0 * hov));
                p.rect(rect, 14.0, CARD.lerp_to_gamma(CARD_HOVER, hov), Stroke::new(1.0, BORDER.lerp_to_gamma(col.gamma_multiply(0.6), hov)), StrokeKind::Inside);
                // little colored accent bar
                p.rect_filled(Rect::from_min_size(rect.min + vec2(16.0, 16.0), vec2(18.0, 4.0)), 2.0, col);
                p.text(rect.min + vec2(42.0, 18.0), Align2::LEFT_CENTER, &label, bold(11.0), DIM);
                let vg = p.layout_no_wrap(value, bold(28.0), TEXT);
                let scale = ((rect.width() - 28.0) / vg.size().x).min(1.0);
                let vg = if scale < 1.0 {
                    p.layout_no_wrap(vg.job.text.clone(), bold(28.0 * scale), TEXT)
                } else {
                    vg
                };
                p.galley(rect.min + vec2(16.0, 30.0), vg, TEXT);
                p.text(rect.min + vec2(16.0, 76.0), Align2::LEFT_CENTER, sub, FontId::proportional(12.5), DIM);
                let t = ctx.input(|i| i.time) as f32;
                if ci == 0 {
                    if let Some(f) = ring {
                        let shown = ctx.animate_value_with_time(Id::new("stat_ring"), f, 0.5);
                        let c = pos2(rect.right() - 40.0, rect.center().y);
                        paint_ring(p, c, 24.0, 5.0, shown, col, t);
                    }
                }
                if ci == 1 && graph && self.speed_hist.len() > 1 {
                    let area = Rect::from_min_max(pos2(rect.center().x + 6.0, rect.top() + 22.0), pos2(rect.right() - 14.0, rect.bottom() - 14.0));
                    paint_sparkline(p, area, &self.speed_hist, col);
                }
            }
        });
    }

    fn ui_missing_ffmpeg(&mut self, ui: &mut egui::Ui) {
        card_frame(WARN.gamma_multiply(0.12), WARN.gamma_multiply(0.5)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if self.looking_for_tools {
                ui.horizontal(|ui| {
                    spinner(ui, 16.0, WARN);
                    ui.label("Looking for ffmpeg…");
                });
                return;
            }
            ui.label(RichText::new("ffmpeg isn't installed").font(bold(16.0)).color(WARN));
            ui.label("SubBurner uses ffmpeg (free) to do the actual video work. Click Install: a window opens and installs it. Then click Check again.");
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if cfg!(windows) && primary_button(ui, "Install ffmpeg", true, 34.0).clicked() {
                    install_ffmpeg_window();
                }
                if ghost_button(ui, "Check again", true).clicked() {
                    self.look_for_tools();
                }
            });
        });
        ui.add_space(10.0);
    }

    fn browse_files(&mut self) {
        if let Some(f) = rfd::FileDialog::new().add_filter("Videos", VIDEO_EXTS).set_title("Pick videos").pick_files() {
            self.add_paths(f);
        }
    }

    fn ui_file_list(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let t = ctx.input(|i| i.time) as f32;

        ui.horizontal(|ui| {
            ui.label(RichText::new("Episodes").font(bold(16.0)).color(TEXT));
            if !self.files.is_empty() {
                count_badge(ui, self.files.len());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let free = !self.running;
                if ghost_button(ui, "Clear", free && !self.files.is_empty()).clicked() {
                    self.files.clear();
                    self.selected = None;
                    self.banner = None;
                    self.summary = None;
                }
                if ghost_button(ui, "Remove", free && self.selected.is_some()).clicked() {
                    if let Some(i) = self.selected.take() {
                        if i < self.files.len() {
                            self.files.remove(i);
                        }
                    }
                }
                if ghost_button(ui, "+  Folder", free).clicked() {
                    if let Some(d) = rfd::FileDialog::new().set_title("Pick a folder of videos").pick_folder() {
                        self.add_paths(vec![d]);
                    }
                }
                if ghost_button(ui, "+  Videos", free).clicked() {
                    self.browse_files();
                }
            });
        });
        ui.add_space(8.0);

        let avail = ui.available_size();
        let (zone, zone_resp) = ui.allocate_exact_size(avail, Sense::click());

        if self.files.is_empty() {
            // ---- empty drop zone
            let hov = ctx.animate_bool_with_time(Id::new("dz_hover"), hovering || zone_resp.hovered(), 0.2);
            let p = ui.painter();
            p.rect_filled(zone, 16.0, CARD.lerp_to_gamma(ACCENT.gamma_multiply(0.18), hov * if hovering { 1.0 } else { 0.4 }));
            let inner = zone.shrink(6.0);
            let pts = [inner.left_top(), inner.right_top(), inner.right_bottom(), inner.left_bottom(), inner.left_top()];
            let col = BORDER.lerp_to_gamma(ACCENT, hov);
            let off = if hovering { t * 30.0 } else { 0.0 };
            for s in Shape::dashed_line_with_offset(&pts, Stroke::new(1.5, col), &[10.0], &[7.0], off) {
                p.add(s);
            }
            let c = zone.center() + vec2(0.0, -26.0 + (t * 2.2).sin() * 4.0 * (0.4 + hov));
            paint_drop_icon(p, c, 1.0 + 0.12 * hov, ACCENT.lerp_to_gamma(ACCENT_HI, hov));
            p.text(
                zone.center() + vec2(0.0, 30.0),
                Align2::CENTER_CENTER,
                if hovering { "Drop it!" } else { "Drop episodes or a whole folder here" },
                bold(18.0),
                TEXT,
            );
            p.text(zone.center() + vec2(0.0, 54.0), Align2::CENTER_CENTER, "or click to browse", FontId::proportional(13.5), DIM);
            if zone_resp.clicked() && !self.running {
                self.browse_files();
            }
            if zone_resp.hovered() || hovering {
                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                ctx.request_repaint();
            }
            return;
        }

        // ---- list of episode cards
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(zone));
        let no_tools = self.tools.is_none();
        let mut clicked = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(&mut child, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            for (i, e) in self.files.iter().enumerate() {
                let row_id = Id::new(("row", &e.path));
                let appear = ui.ctx().animate_bool_with_time(row_id.with("in"), true, 0.45);
                if appear < 1.0 {
                    ui.ctx().request_repaint();
                }
                ui.scope(|ui| {
                ui.set_opacity(appear);
                // slide in from the right as it appears
                let slide = (1.0 - appear).powi(2) * 40.0;
                let bg = ui.painter().add(Shape::Noop);
                let selected = self.selected == Some(i);
                let resp = egui::Frame::NONE
                    .inner_margin(egui::Margin { left: 14 + slide as i8, right: 14, top: 12, bottom: 12 })
                    .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (ir, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
                        status_icon(ui, ir, &e.status, row_id);
                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let (txt, col) = e.status.pill(no_tools);
                                    let pr = pill(ui, &txt, col);
                                    match &e.status {
                                        Status::Failed(m) | Status::Unreadable(m) => {
                                            pr.on_hover_text(m);
                                        }
                                        Status::Done { out, how, .. } => {
                                            pr.on_hover_text(format!("Saved to {out}\n{how}"));
                                        }
                                        _ => {}
                                    }
                                    if let Status::Encoding(p) = &e.status {
                                        let pct = ui.ctx().animate_value_with_time(row_id.with("pct"), p.frac * 100.0, 0.35);
                                        ui.label(RichText::new(format!("{pct:.0}%")).font(bold(15.0)).color(TEXT));
                                    }
                                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                        let name = e.path.file_name().unwrap_or_default().to_string_lossy();
                                        ui.add(egui::Label::new(RichText::new(&*name).font(bold(14.5)).color(TEXT)).truncate().selectable(false))
                                            .on_hover_text(e.path.to_string_lossy());
                                    });
                                });
                            });
                            ui.add_space(2.0);
                            let meta = meta_line(e);
                            ui.label(RichText::new(meta).size(12.5).color(DIM));
                            if let Status::Encoding(p) = &e.status {
                                ui.add_space(6.0);
                                progress_bar(ui, row_id.with("bar"), p.frac, 6.0, ACCENT, true);
                                ui.add_space(2.0);
                                let dur = e.info.as_ref().map(|i| i.duration).unwrap_or(0.0);
                                let left = if p.speed_x > 0.05 { Some(dur * (1.0 - p.frac as f64) / p.speed_x) } else { None };
                                let txt = if p.speed_x > 0.0 {
                                    format!(
                                        "{:.1}× real-time   ·   {:.0} fps   ·   {} left",
                                        p.speed_x,
                                        p.fps,
                                        left.map(fmt_clock).unwrap_or("…".into())
                                    )
                                } else {
                                    "starting…".into()
                                };
                                ui.label(RichText::new(txt).size(12.0).color(ACCENT_HI));
                            }
                        });
                    });
                });
                let rect = resp.response.rect;
                let r = ui.interact(rect, row_id, Sense::click());
                let hov = ui.ctx().animate_bool_with_time(row_id.with("h"), r.hovered(), 0.15);
                let sel = ui.ctx().animate_bool_with_time(row_id.with("s"), selected, 0.2);
                let encoding = matches!(e.status, Status::Encoding(_));
                let rect = rect.translate(vec2(slide, 0.0));
                let t = ui.input(|i| i.time) as f32;
                let mut fill = CARD.lerp_to_gamma(CARD_HOVER, hov);
                let mut shapes: Vec<Shape> = Vec::new();
                let mut stroke = Stroke::new(1.0 + sel, BORDER.lerp_to_gamma(ACCENT, sel));
                if encoding {
                    fill = fill.lerp_to_gamma(ACCENT.gamma_multiply(0.25), 0.35);
                    // slow "breathing" glow around the card that's working
                    let breath = 0.5 + 0.5 * (t * 2.4).sin();
                    for k in 1..=3 {
                        let k = k as f32;
                        shapes.push(Shape::rect_filled(rect.expand(k * 3.0), 12.0 + k * 3.0, ACCENT.gamma_multiply(0.035 * (0.5 + breath))));
                    }
                    stroke = Stroke::new(1.5, ACCENT.gamma_multiply(0.45 + 0.4 * breath));
                }
                shapes.push(egui::epaint::RectShape::new(rect, 12.0, fill, stroke, StrokeKind::Inside).into());
                if matches!(e.status, Status::Done { .. }) {
                    // green flash that fades when an episode finishes
                    let k = ui.ctx().animate_bool_with_time(row_id.with("flash"), true, 1.2);
                    if k < 1.0 {
                        shapes.push(Shape::rect_filled(rect, 12.0, GOOD.gamma_multiply(0.22 * (1.0 - k))));
                        ui.ctx().request_repaint();
                    }
                }
                ui.painter().set(bg, Shape::Vec(shapes));
                if r.clicked() {
                    clicked = Some(i);
                }
                });
            }
        });
        if let Some(i) = clicked {
            self.selected = if self.selected == Some(i) { None } else { Some(i) };
        }
        if hovering {
            // overlay while dragging more files over the list
            let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::new("drop_overlay")));
            p.rect(zone, 16.0, BG.gamma_multiply(0.75), Stroke::new(2.0, ACCENT), StrokeKind::Inside);
            paint_drop_icon(&p, zone.center() + vec2(0.0, -16.0 + (t * 2.5).sin() * 4.0), 1.1, ACCENT_HI);
            p.text(zone.center() + vec2(0.0, 36.0), Align2::CENTER_CENTER, "Drop to add", bold(18.0), TEXT);
            ctx.request_repaint();
        }
    }

    fn ui_sidebar(&mut self, ui: &mut egui::Ui) {
        let editable = !self.running && !self.previewing;
        let col_w = ui.available_width();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(col_w - 2.0);
            ui.add_space(4.0);
            // ---------- tracks
            section(ui, "Subtitles & audio");
            card_frame(CARD, BORDER).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let Some((rpath, info)) = self.reference().map(|(p, i)| (p.to_path_buf(), i.clone())) else {
                    ui.label(RichText::new("Add a video to pick its tracks.").color(DIM));
                    return;
                };
                ui.add_enabled_ui(editable, |ui| {
                    field_label(ui, "Burn in");
                    let sel = self.sub_choice.and_then(|n| info.subs.get(n)).map(|t| t.label()).unwrap_or("None (just convert)".into());
                    egui::ComboBox::from_id_salt("subs").width(ui.available_width()).height(320.0).truncate().selected_text(sel.clone()).show_ui(ui, |ui| {
                        for t in &info.subs {
                            ui.selectable_value(&mut self.sub_choice, Some(t.n), t.label());
                        }
                        ui.selectable_value(&mut self.sub_choice, None, "None (just convert)");
                    }).response.on_hover_text(&sel);
                    ui.add_space(8.0);
                    field_label(ui, "Audio");
                    let sel = self.audio_choice.and_then(|n| info.audio.get(n)).map(|t| t.label()).unwrap_or("No audio".into());
                    egui::ComboBox::from_id_salt("audio").width(ui.available_width()).truncate().selected_text(sel.clone()).show_ui(ui, |ui| {
                        for t in &info.audio {
                            ui.selectable_value(&mut self.audio_choice, Some(t.n), t.label());
                        }
                    }).response.on_hover_text(&sel);
                });
                if let Some(t) = self.sub_choice.and_then(|n| info.subs.get(n)) {
                    let tl = t.title.to_lowercase();
                    if tl.contains("sign") || tl.contains("song") || t.forced {
                        ui.add_space(6.0);
                        ui.label(RichText::new("⚠ Looks like a signs/songs-only track. Normal dialogue won't get subtitles.").size(12.5).color(WARN));
                    }
                } else if info.subs.is_empty() {
                    ui.add_space(6.0);
                    ui.label(RichText::new("This video has no subtitle tracks inside it.").size(12.5).color(WARN));
                }
                ui.add_space(6.0);
                let name = rpath.file_name().unwrap_or_default().to_string_lossy().to_string();
                let more = if self.files.len() > 1 { " Other episodes use the matching tracks automatically." } else { "" };
                ui.label(RichText::new(format!("From \"{name}\".{more}")).size(11.5).color(FAINT));
            });

            ui.add_space(14.0);
            // ---------- speed
            section(ui, "Speed");
            card_frame(CARD, BORDER).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let opts: Vec<(Speed, &str)> = Speed::ALL.iter().map(|s| (*s, s.label())).collect();
                segmented(ui, "speed", &mut self.speed, &opts, editable);
                ui.add_space(6.0);
                ui.label(RichText::new(self.speed.hint()).size(12.5).color(DIM));

                ui.add_space(12.0);
                field_label(ui, "Videos at once");
                let gpu = self.encoder != Encoder::X264;
                let opts = [(1usize, "1"), (2, "2"), (3, "3")];
                let mut par = self.workers();
                if segmented(ui, "par", &mut par, &opts, editable && gpu) {
                    self.parallel = par;
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new(if gpu {
                        "Runs episodes side by side so your GPU never sits idle. 2 is the sweet spot."
                    } else {
                        "The CPU encoder already uses every core, so it runs one at a time."
                    })
                    .size(12.5)
                    .color(DIM),
                );

                if self.encoders.len() > 1 || self.detecting {
                    ui.add_space(12.0);
                    field_label(ui, "Encoder");
                    if self.detecting {
                        ui.horizontal(|ui| {
                            spinner(ui, 14.0, ACCENT);
                            ui.label(RichText::new("checking your graphics card…").color(DIM));
                        });
                    } else {
                        ui.add_enabled_ui(editable, |ui| {
                            egui::ComboBox::from_id_salt("enc").width(ui.available_width()).truncate().selected_text(self.encoder.label()).show_ui(ui, |ui| {
                                for e in &self.encoders {
                                    ui.selectable_value(&mut self.encoder, *e, e.label());
                                }
                            });
                        });
                    }
                }
            });

            ui.add_space(14.0);
            // ---------- file size / resolution
            section(ui, "File size");
            card_frame(CARD, BORDER).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let mut changed = toggle(ui, "size_on", &mut self.size_on, "Keep each video under a size", editable);
                let t = ui.ctx().animate_bool_with_time(Id::new("size_open"), self.size_on, 0.2);
                if t > 0.0 {
                    ui.scope(|ui| {
                        ui.set_opacity(t);
                        ui.add_space(8.0 * t);
                        ui.horizontal(|ui| {
                            ui.add_enabled_ui(editable && self.size_on, |ui| {
                                let r = ui.add(
                                    egui::DragValue::new(&mut self.size_mb)
                                        .range(10..=50_000)
                                        .speed(1.0)
                                        .suffix(" MB"),
                                );
                                changed |= r.changed();
                                for mb in [100u32, 250, 500] {
                                    if ghost_button(ui, &format!("{mb}"), editable && self.size_on).clicked() {
                                        self.size_mb = mb;
                                        changed = true;
                                    }
                                }
                            });
                        });
                        ui.add_space(4.0);
                        // what that means for the selected episode
                        if let Some((_, info)) = self.reference() {
                            let kbps = bitrate_for(self.size_mb, info.duration);
                            let h = self.max_height.map(|m| m.min(info.height)).unwrap_or(info.height).max(1);
                            let w = (info.width as f64 * h as f64 / info.height.max(1) as f64) as u32;
                            // bitrate needed scales roughly with pixel count; 720p anime looks good from ~900 kbps
                            let per720 = kbps as f64 / ((w as f64 * h as f64) / (1280.0 * 720.0)).max(0.1);
                            let (verdict, col) = if per720 >= 1100.0 {
                                ("looks great", GOOD)
                            } else if per720 >= 600.0 {
                                ("looks good", GOOD)
                            } else if per720 >= 350.0 {
                                ("okay, a bit soft in fast scenes", WARN)
                            } else {
                                ("blurry; pick a lower resolution or a bigger limit", BAD)
                            };
                            ui.label(
                                RichText::new(format!("≈ {kbps} kbps for a {} episode at {h}p:", fmt_clock(info.duration)))
                                    .size(12.5)
                                    .color(DIM),
                            );
                            ui.label(RichText::new(verdict).font(bold(13.0)).color(col));
                        }
                        ui.label(
                            RichText::new("Google Drive's direct links stop working above 100 MB, so use 100 for Minecraft screens.")
                                .size(11.5)
                                .color(FAINT),
                        );
                    });
                }
                ui.add_space(12.0);
                field_label(ui, "Resolution");
                let opts = [(None, "Original"), (Some(1080u32), "1080p"), (Some(720), "720p"), (Some(480), "480p")];
                changed |= segmented(ui, "res", &mut self.max_height, &opts, editable);
                ui.add_space(6.0);
                ui.label(
                    RichText::new(match self.max_height {
                        None => "Keeps the original size.",
                        Some(1080) => "Bigger videos are shrunk to 1080p.",
                        Some(720) => "Shrinks to 720p: much smaller files, still sharp on a laptop or in-game screen.",
                        _ => "Shrinks to 480p: tiny files, softer picture.",
                    })
                    .size(12.5)
                    .color(DIM),
                );
                if changed {
                    self.save_settings();
                }
            });

            ui.add_space(14.0);
            // ---------- quality
            section(ui, "Quality");
            card_frame(CARD, BORDER).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if self.size_on {
                    ui.label(RichText::new("Set automatically by the size limit").font(bold(14.0)).color(DIM));
                    ui.label(
                        RichText::new("SubBurner picks the best quality that still fits, and redoes a video if it comes out too big.")
                            .size(12.0)
                            .color(FAINT),
                    );
                    return;
                }
                ui.horizontal(|ui| {
                    let shown = ui.ctx().animate_value_with_time(Id::new("q_anim"), self.quality as f32, 0.2);
                    ui.label(RichText::new(format!("{shown:.0}")).font(bold(30.0)).color(TEXT));
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.add_space(6.0);
                        let (hint, col) = match self.quality {
                            0..=19 => ("Very sharp", VIOLET),
                            20..=22 => ("Sharp", ACCENT_HI),
                            23..=25 => ("Great for streaming", GOOD),
                            26..=28 => ("Smaller files", WARN),
                            _ => ("Small, softer picture", BAD),
                        };
                        ui.label(RichText::new(hint).font(bold(14.0)).color(col));
                        ui.label(RichText::new("lower number = sharper, bigger file").size(11.5).color(FAINT));
                    });
                });
                ui.add_space(4.0);
                ui.add_enabled_ui(editable, |ui| {
                    ui.spacing_mut().slider_width = ui.available_width() - 8.0;
                    ui.add(egui::Slider::new(&mut self.quality, 16..=32).show_value(false));
                });
            });

            ui.add_space(14.0);
            // ---------- output
            section(ui, "Save to");
            card_frame(CARD, BORDER).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let txt = match &self.out_dir {
                    Some(d) => d.to_string_lossy().to_string(),
                    None => "A \"Subbed\" folder next to each video".into(),
                };
                ui.add(egui::Label::new(RichText::new(txt).color(TEXT)).truncate());
                ui.add_space(6.0);
                ui.add_enabled_ui(editable, |ui| {
                    ui.horizontal(|ui| {
                        if ghost_button(ui, "Change…", editable).clicked() {
                            if let Some(d) = rfd::FileDialog::new().set_title("Where should the finished videos go?").pick_folder() {
                                self.out_dir = Some(d);
                                self.save_settings();
                            }
                        }
                        if self.out_dir.is_some() && ghost_button(ui, "Reset", editable).clicked() {
                            self.out_dir = None;
                            self.save_settings();
                        }
                    });
                    ui.add_space(8.0);
                    if toggle(ui, "skip", &mut self.skip_existing, "Skip videos already converted", editable) {
                        self.save_settings();
                    }
                });
            });
            ui.add_space(8.0);
        });
    }

    fn ui_bottom(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        ui.add_space(12.0);

        // ---- overall progress
        if self.running || self.previewing {
            let (label, frac, extra) = if self.previewing {
                let p = self.preview_prog.clone().unwrap_or_default();
                ("Making a 20-second preview".to_string(), p.frac, if p.speed_x > 0.0 { format!("{:.1}×", p.speed_x) } else { String::new() })
            } else {
                let (frac, sx, _, _, _) = self.live_numbers();
                let n_run = self.files.iter().filter(|e| e.in_run).count();
                let n_done = self.files.iter().filter(|e| e.in_run && e.status.finished()).count();
                let active = self.files.iter().filter(|e| matches!(e.status, Status::Encoding(_))).count();
                (
                    format!("Overall  ·  {n_done} of {n_run} done  ·  {active} burning now"),
                    frac,
                    if sx > 0.0 { format!("{sx:.1}× combined") } else { String::new() },
                )
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).font(bold(13.5)).color(TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let pct = ctx.animate_value_with_time(Id::new("overall_pct"), frac * 100.0, 0.4);
                    ui.label(RichText::new(format!("{pct:.0}%")).font(bold(20.0)).color(ACCENT_HI));
                    if !extra.is_empty() {
                        ui.label(RichText::new(extra).size(12.5).color(DIM));
                    }
                });
            });
            ui.add_space(4.0);
            progress_bar(ui, Id::new("overall_bar"), frac, 12.0, ACCENT, true);
            ui.add_space(10.0);
        }

        // ---- banner (fades in)
        if let Some((col, msg, since)) = self.banner.clone() {
            let a = (((now - since) / 0.35) as f32).clamp(0.0, 1.0);
            if a < 1.0 {
                ctx.request_repaint();
            }
            ui.scope(|ui| {
                ui.set_opacity(a);
                card_frame(col.gamma_multiply(0.14), col.gamma_multiply(0.55)).inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 4.5, col);
                        ui.label(RichText::new(msg).font(bold(14.0)).color(TEXT));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let (r, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
                            let hov = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.12);
                            let c = r.center();
                            let st = Stroke::new(1.6, DIM.lerp_to_gamma(TEXT, hov));
                            ui.painter().line_segment([c + vec2(-4.5, -4.5), c + vec2(4.5, 4.5)], st);
                            ui.painter().line_segment([c + vec2(4.5, -4.5), c + vec2(-4.5, 4.5)], st);
                            if resp.clicked() {
                                self.banner = None;
                            }
                        });
                    });
                });
            });
            ui.add_space(10.0);
        }

        // ---- buttons
        let busy = self.running || self.previewing;
        let ready = self.tools.is_some() && !self.detecting && self.files.iter().any(|e| e.info.is_some());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let todo = self.files.iter().filter(|e| e.info.is_some() && !matches!(e.status, Status::Done { .. })).count();
            let label = if self.running {
                let n = (now * 2.5) as usize % 4;
                format!("Burning{}{}", ".".repeat(n), " ".repeat(3 - n))
            } else if todo > 0 {
                format!("▶  Start  ·  {todo} video{}", if todo == 1 { "" } else { "s" })
            } else {
                "▶  Start".to_string()
            };
            if primary_button(ui, &label, ready && !busy, 44.0).clicked() {
                self.start();
            }
            if secondary_button(ui, "Preview 20 sec", ready && !busy)
                .on_hover_text("Burns a 20-second clip of the selected video and plays it, so you can check the subtitles first.")
                .clicked()
            {
                self.preview();
            }
            if busy && danger_button(ui, "Cancel").clicked() {
                self.cancel.store(true, Ordering::Relaxed);
            }
            if let Some(d) = self.last_out.clone() {
                if d.exists() && secondary_button(ui, "Open folder", true).clicked() {
                    open_in_system(&d);
                }
            }
        });
        ui.add_space(8.0);
        egui::CollapsingHeader::new(RichText::new("Log").size(13.0).color(DIM)).default_open(false).show(ui, |ui| {
            card_frame(PANEL, BORDER).inner_margin(8.0).show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical().max_height(150.0).stick_to_bottom(true).auto_shrink([false, true]).show(ui, |ui| {
                    for l in &self.log {
                        ui.label(RichText::new(l).monospace().size(12.0).color(DIM));
                    }
                });
            });
        });
        ui.add_space(8.0);
    }

    fn paint_confetti(&mut self, ctx: &egui::Context) {
        let Some(t0) = self.celebrate_at else { return };
        let t = (ctx.input(|i| i.time) - t0) as f32;
        if t > 2.2 {
            self.celebrate_at = None;
            return;
        }
        let screen = ctx.screen_rect();
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::new("confetti")));
        let cols = [ACCENT, ACCENT_HI, VIOLET, GOOD, WARN, BAD];
        let fade = (1.0 - (t - 1.5).max(0.0) / 0.7).clamp(0.0, 1.0);
        for i in 0..70u32 {
            // cheap deterministic "random"
            let h = |k: u32| ((i.wrapping_mul(2654435761).wrapping_add(k.wrapping_mul(40503))) % 1000) as f32 / 1000.0;
            let x0 = screen.width() * (0.25 + 0.5 * h(1));
            let vx = (h(2) - 0.5) * 700.0;
            let vy = -500.0 - h(3) * 450.0;
            let pos = pos2(x0 + vx * t, screen.bottom() - 60.0 + vy * t + 900.0 * t * t);
            let s = 4.0 + h(4) * 4.0;
            let col = cols[(i as usize) % cols.len()].gamma_multiply(fade);
            let ang = t * (4.0 + h(5) * 8.0);
            let d = vec2(ang.cos(), ang.sin()) * s;
            p.add(Shape::convex_polygon(
                vec![pos + d, pos + vec2(-d.y, d.x) * 0.5, pos - d, pos - vec2(-d.y, d.x) * 0.5],
                col,
                Stroke::NONE,
            ));
        }
        ctx.request_repaint();
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_messages(ctx);
        self.sync_reference();

        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() && !self.running {
            self.add_paths(dropped);
        }
        // test hook: SUBBURNER_AUTOSTART=1 starts the batch once everything is read
        if !self.running
            && self.summary.is_none()
            && self.tools.is_some()
            && !self.detecting
            && !self.files.is_empty()
            && self.files.iter().all(|e| e.info.is_some())
            && std::env::var_os("SUBBURNER_AUTOSTART").is_some()
            && !ctx.data(|d| d.get_temp::<bool>(Id::new("autostarted")).unwrap_or(false))
        {
            ctx.data_mut(|d| d.insert_temp(Id::new("autostarted"), true));
            self.start();
        }
        // keep animations smooth while something is moving
        if self.running || self.previewing || self.detecting || self.looking_for_tools {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }

        egui::TopBottomPanel::top("header")
            .frame(egui::Frame::NONE.fill(PANEL).inner_margin(egui::Margin::symmetric(20, 14)))
            .show_separator_line(false)
            .show(ctx, |ui| self.ui_header(ui));

        egui::SidePanel::right("settings")
            .exact_width(330.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.fill(PANEL).inner_margin(egui::Margin { left: 6, right: 20, top: 14, bottom: 14 }))
            .show(ctx, |ui| self.ui_sidebar(ui));

        egui::TopBottomPanel::bottom("bottom")
            .frame(egui::Frame::NONE.fill(PANEL).inner_margin(egui::Margin::symmetric(20, 0)))
            .show_separator_line(false)
            .show(ctx, |ui| self.ui_bottom(ui));

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(BG).inner_margin(egui::Margin::symmetric(20, 16)))
            .show(ctx, |ui| {
                if self.tools.is_none() {
                    self.ui_missing_ffmpeg(ui);
                }
                self.ui_stats(ui);
                ui.add_space(16.0);
                self.ui_file_list(ui);
            });

        self.paint_confetti(ctx);

        // show progress in the window/taskbar title
        let title = if self.running {
            format!("{:.0}% · SubBurner", self.live_numbers().0 * 100.0)
        } else {
            "SubBurner".to_string()
        };
        if title != self.title {
            self.title = title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_settings();
        self.cancel.store(true, Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(700));
    }
}

// ---------------------------------------------------------------- widgets

fn card_frame(fill: Color32, stroke: Color32) -> egui::Frame {
    egui::Frame::NONE.fill(fill).stroke(Stroke::new(1.0, stroke)).corner_radius(14.0).inner_margin(14.0)
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title.to_uppercase()).font(bold(11.5)).color(DIM));
    ui.add_space(6.0);
}

fn field_label(ui: &mut egui::Ui, s: &str) {
    ui.label(RichText::new(s).size(12.5).color(DIM));
    ui.add_space(2.0);
}

fn count_badge(ui: &mut egui::Ui, n: usize) {
    let g = ui.painter().layout_no_wrap(n.to_string(), bold(12.0), TEXT);
    let (r, _) = ui.allocate_exact_size(vec2(g.size().x + 14.0, 20.0), Sense::hover());
    ui.painter().rect_filled(r, 10.0, INPUT);
    ui.painter().galley(r.center() - g.size() / 2.0, g, TEXT);
}

fn pill(ui: &mut egui::Ui, text: &str, col: Color32) -> egui::Response {
    let g = ui.painter().layout_no_wrap(text.to_string(), bold(11.5), col);
    let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + 18.0, 22.0), Sense::hover());
    ui.painter().rect(r, 11.0, col.gamma_multiply(0.14), Stroke::new(1.0, col.gamma_multiply(0.35)), StrokeKind::Inside);
    ui.painter().galley(r.center() - g.size() / 2.0, g, col);
    resp
}

fn chip(ui: &mut egui::Ui, text: &str, col: Color32, pulse: bool) {
    let g = ui.painter().layout_no_wrap(text.to_string(), bold(12.5), TEXT);
    let (r, _) = ui.allocate_exact_size(vec2(g.size().x + 40.0, 30.0), Sense::hover());
    let p = ui.painter();
    p.rect(r, 15.0, CARD, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    let c = pos2(r.left() + 16.0, r.center().y);
    if pulse {
        let t = ui.input(|i| i.time) as f32;
        let k = (t * 1.6).fract();
        p.circle_filled(c, 4.0 + 7.0 * k, col.gamma_multiply(0.35 * (1.0 - k)));
        ui.ctx().request_repaint();
    }
    p.circle_filled(c, 4.0, col);
    p.galley(pos2(r.left() + 28.0, r.center().y - g.size().y / 2.0), g, TEXT);
}

fn button_base(ui: &mut egui::Ui, text: &str, enabled: bool, h: f32, font: FontId, min_w: f32) -> (Rect, egui::Response, f32, f32) {
    let g = ui.painter().layout_no_wrap(text.to_string(), font, TEXT);
    let w = (g.size().x + 32.0).max(min_w);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (r, resp) = ui.allocate_exact_size(vec2(w, h), sense);
    let hov = ui.ctx().animate_bool_with_time(resp.id, resp.hovered() && enabled, 0.15);
    let press = if resp.is_pointer_button_down_on() && enabled { 1.0 } else { 0.0 };
    if resp.hovered() && enabled {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    (r, resp, hov, press)
}

fn primary_button(ui: &mut egui::Ui, text: &str, enabled: bool, h: f32) -> egui::Response {
    let font = bold(15.5);
    let (r, resp, hov, press) = button_base(ui, text, enabled, h, font.clone(), 200.0);
    let p = ui.painter();
    let r = r.shrink(press * 1.5);
    if enabled {
        // soft glow
        for k in 1..=4 {
            let k = k as f32;
            p.rect_filled(r.expand(k * 2.5 * (0.5 + hov)), 12.0 + k * 2.5, ACCENT.gamma_multiply(0.05 * (0.6 + hov)));
        }
        let base = ACCENT.lerp_to_gamma(ACCENT_HI, hov);
        gradient_pill(p, r, 12.0, base, VIOLET.lerp_to_gamma(ACCENT_HI, 0.35 + 0.3 * hov));
        let t = ui.input(|i| i.time) as f32;
        let pc = p.with_clip_rect(r.shrink(1.0));
        if hov > 0.0 {
            // light sweep across the button while hovered
            let x = r.left() - 60.0 + ((t * 0.9).fract()) * (r.width() + 120.0);
            pc.add(Shape::convex_polygon(
                vec![pos2(x, r.bottom()), pos2(x + 26.0, r.bottom()), pos2(x + 50.0, r.top()), pos2(x + 24.0, r.top())],
                Color32::WHITE.gamma_multiply(0.16 * hov),
                Stroke::NONE,
            ));
            ui.ctx().request_repaint();
        }
        // ripple from where it was clicked
        let rid = resp.id.with("ripple");
        if resp.clicked() {
            let pos = resp.interact_pointer_pos().unwrap_or(r.center());
            ui.ctx().data_mut(|d| d.insert_temp(rid, (t, pos)));
        }
        if let Some((t0, pos)) = ui.ctx().data(|d| d.get_temp::<(f32, egui::Pos2)>(rid)) {
            let k = (t - t0) / 0.6;
            if (0.0..1.0).contains(&k) {
                pc.circle_filled(pos, 10.0 + k * r.width(), Color32::WHITE.gamma_multiply(0.25 * (1.0 - k)));
                ui.ctx().request_repaint();
            }
        }
        // a lighter top half gives it some depth
        let top = Rect::from_min_max(r.min, pos2(r.max.x, r.center().y));
        p.rect_filled(top, CornerRadius { nw: 12, ne: 12, sw: 0, se: 0 }, Color32::WHITE.gamma_multiply(0.06));
        p.text(r.center(), Align2::CENTER_CENTER, text, font, Color32::WHITE);
    } else {
        p.rect_filled(r, 12.0, INPUT);
        p.text(r.center(), Align2::CENTER_CENTER, text, font, FAINT);
    }
    resp
}

fn secondary_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> egui::Response {
    let font = bold(14.0);
    let (r, resp, hov, press) = button_base(ui, text, enabled, 44.0, font.clone(), 0.0);
    let p = ui.painter();
    let r = r.shrink(press * 1.5);
    p.rect(r, 12.0, INPUT.lerp_to_gamma(CARD_HOVER, hov), Stroke::new(1.0, BORDER.lerp_to_gamma(ACCENT, hov)), StrokeKind::Inside);
    p.text(r.center(), Align2::CENTER_CENTER, text, font, if enabled { TEXT } else { FAINT });
    resp
}

fn danger_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let font = bold(14.0);
    let (r, resp, hov, press) = button_base(ui, text, true, 44.0, font.clone(), 0.0);
    let p = ui.painter();
    let r = r.shrink(press * 1.5);
    p.rect(r, 12.0, BAD.gamma_multiply(0.12 + 0.12 * hov), Stroke::new(1.0, BAD.gamma_multiply(0.6)), StrokeKind::Inside);
    p.text(r.center(), Align2::CENTER_CENTER, text, font, BAD.lerp_to_gamma(Color32::WHITE, hov * 0.5));
    resp
}

fn ghost_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> egui::Response {
    let font = FontId::proportional(13.5);
    let (r, resp, hov, press) = button_base(ui, text, enabled, 30.0, font.clone(), 0.0);
    let p = ui.painter();
    let r = r.shrink(press);
    p.rect(r, 9.0, CARD.lerp_to_gamma(CARD_HOVER, hov), Stroke::new(1.0, BORDER.lerp_to_gamma(ACCENT, hov * 0.7)), StrokeKind::Inside);
    p.text(r.center(), Align2::CENTER_CENTER, text, font, if enabled { TEXT } else { FAINT });
    resp
}

/// Pill-shaped option picker with a highlight that slides to the chosen option.
fn segmented<T: PartialEq + Copy>(ui: &mut egui::Ui, id: &str, value: &mut T, opts: &[(T, &str)], enabled: bool) -> bool {
    let h = 36.0;
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(rect, 11.0, INPUT);
    let n = opts.len() as f32;
    let seg_w = (w - 8.0) / n;
    let idx = opts.iter().position(|(v, _)| v == value).unwrap_or(0) as f32;
    let x = ui.ctx().animate_value_with_time(Id::new(("seg", id)), idx, 0.22);
    let slot = |i: f32| Rect::from_min_size(pos2(rect.left() + 4.0 + i * seg_w, rect.top() + 4.0), vec2(seg_w, h - 8.0));
    let hl = slot(x);
    p.rect_filled(hl, 8.0, if enabled { ACCENT } else { TRACK });
    let mut changed = false;
    for (i, (v, label)) in opts.iter().enumerate() {
        let r = slot(i as f32);
        let resp = ui.interact(r, Id::new(("seg", id, i)), if enabled { Sense::click() } else { Sense::hover() });
        let selected = *v == *value;
        let hov = ui.ctx().animate_bool_with_time(resp.id, resp.hovered() && enabled && !selected, 0.12);
        if hov > 0.0 {
            p.rect_filled(r, 8.0, Color32::WHITE.gamma_multiply(0.05 * hov));
        }
        if resp.hovered() && enabled && !selected {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let col = if selected && enabled {
            Color32::WHITE
        } else if enabled {
            DIM.lerp_to_gamma(TEXT, hov)
        } else {
            FAINT
        };
        p.text(r.center(), Align2::CENTER_CENTER, *label, bold(13.5), col);
        if resp.clicked() && enabled && !selected {
            *value = *v;
            changed = true;
        }
    }
    changed
}

/// iOS-style switch with a sliding knob.
fn toggle(ui: &mut egui::Ui, id: &str, on: &mut bool, label: &str, enabled: bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let (r, resp) = ui.allocate_exact_size(vec2(42.0, 24.0), if enabled { Sense::click() } else { Sense::hover() });
        if resp.clicked() {
            *on = !*on;
            changed = true;
        }
        let t = ui.ctx().animate_bool_with_time(Id::new(("tg", id)), *on, 0.18);
        let p = ui.painter();
        p.rect_filled(r, 12.0, TRACK.lerp_to_gamma(if enabled { ACCENT } else { FAINT }, t));
        let x = egui::lerp((r.left() + 12.0)..=(r.right() - 12.0), t);
        p.circle_filled(pos2(x, r.center().y), 9.0, Color32::WHITE);
        let l = ui.add(egui::Label::new(RichText::new(label).color(if enabled { TEXT } else { FAINT })).sense(Sense::click()));
        if enabled && l.clicked() {
            *on = !*on;
            changed = true;
        }
    });
    changed
}

/// Rounded progress bar: eases toward the real value, with a light sweep while working.
fn progress_bar(ui: &mut egui::Ui, id: Id, frac: f32, height: f32, color: Color32, active: bool) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, height), Sense::hover());
    let shown = ui.ctx().animate_value_with_time(id, frac.clamp(0.0, 1.0), 0.4);
    let p = ui.painter();
    let rr = height / 2.0;
    p.rect_filled(rect, rr, TRACK);
    if shown > 0.002 {
        let fill = Rect::from_min_size(rect.min, vec2((w * shown).max(height), height));
        let end = color.lerp_to_gamma(VIOLET, 0.35 + 0.65 * shown);
        gradient_pill(p, fill, rr, color, end);
        if active {
            let t = ui.input(|i| i.time) as f32;
            // diagonal stripes sliding along, like a download bar
            let pc = p.with_clip_rect(fill.shrink2(vec2(rr * 0.6, 0.0)));
            let gap = (height * 2.2).max(12.0);
            let off = (t * 28.0) % gap;
            let mut x = fill.left() - height - gap + off;
            while x < fill.right() {
                pc.add(Shape::convex_polygon(
                    vec![
                        pos2(x, fill.bottom()),
                        pos2(x + gap * 0.45, fill.bottom()),
                        pos2(x + gap * 0.45 + height, fill.top()),
                        pos2(x + height, fill.top()),
                    ],
                    Color32::WHITE.gamma_multiply(0.09),
                    Stroke::NONE,
                ));
                x += gap;
            }
            // soft light sweep
            let band = 90.0;
            let sx = fill.left() - band + (t * 0.55).fract() * (fill.width() + band);
            let b = Rect::from_min_max(pos2(sx.max(fill.left()), fill.top()), pos2((sx + band).min(fill.right()), fill.bottom()));
            if b.width() > 1.0 {
                p.rect_filled(b, rr, Color32::WHITE.gamma_multiply(0.10));
            }
            // glowing tip + little sparks trailing behind it
            if shown < 0.999 {
                let tip = pos2(fill.right() - rr, fill.center().y);
                let pulse = 0.5 + 0.5 * (t * 6.0).sin();
                for k in 1..=3 {
                    let k = k as f32;
                    p.circle_filled(tip, rr + k * height * 0.45 * (0.8 + 0.4 * pulse), end.gamma_multiply(0.10 / k));
                }
                p.circle_filled(tip, rr * 0.8, Color32::WHITE.gamma_multiply(0.75));
                for i in 0..6 {
                    let ph = (t * 1.3 + i as f32 / 6.0).fract();
                    let dy = ((i as f32 * 2.1).sin()) * ph * height * 1.4;
                    let pos = tip + vec2(-ph * 36.0, dy);
                    p.circle_filled(pos, (1.0 + height * 0.12) * (1.0 - ph), Color32::WHITE.gamma_multiply(0.55 * (1.0 - ph)));
                }
            }
            ui.ctx().request_repaint();
        }
    }
}

/// Rounded bar filled with a left→right color gradient.
fn gradient_pill(p: &egui::Painter, r: Rect, radius: f32, left: Color32, right: Color32) {
    let rad = radius.min(r.height() / 2.0).min(r.width() / 2.0);
    // rounded ends in the end colors, a gradient in between
    p.rect_filled(Rect::from_min_max(r.min, pos2(r.left() + rad * 2.0, r.bottom())), rad, left);
    p.rect_filled(Rect::from_min_max(pos2(r.right() - rad * 2.0, r.top()), r.max), rad, right);
    let mid = Rect::from_min_max(pos2(r.left() + rad, r.top()), pos2(r.right() - rad, r.bottom()));
    if mid.width() > 0.5 {
        let mut m = egui::epaint::Mesh::default();
        m.colored_vertex(mid.left_top(), left);
        m.colored_vertex(mid.right_top(), right);
        m.colored_vertex(mid.right_bottom(), right);
        m.colored_vertex(mid.left_bottom(), left);
        m.add_triangle(0, 1, 2);
        m.add_triangle(0, 2, 3);
        p.add(Shape::mesh(m));
    }
}

fn arc(p: &egui::Painter, c: egui::Pos2, radius: f32, start: f32, sweep: f32, stroke: Stroke) {
    let n = ((sweep.abs() * 12.0) as usize).max(4);
    let pts: Vec<egui::Pos2> = (0..=n)
        .map(|i| {
            let a = start + sweep * i as f32 / n as f32;
            c + vec2(a.cos(), a.sin()) * radius
        })
        .collect();
    p.add(Shape::line(pts, stroke));
}

/// Circular progress: track, filled arc from 12 o'clock, glowing head.
fn paint_ring(p: &egui::Painter, c: egui::Pos2, radius: f32, width: f32, frac: f32, col: Color32, t: f32) {
    use std::f32::consts::{FRAC_PI_2, TAU};
    p.circle_stroke(c, radius, Stroke::new(width, TRACK));
    let f = frac.clamp(0.0, 1.0);
    if f > 0.003 {
        arc(p, c, radius, -FRAC_PI_2, f * TAU, Stroke::new(width, col));
        let a = -FRAC_PI_2 + f * TAU;
        let head = c + vec2(a.cos(), a.sin()) * radius;
        let pulse = 0.5 + 0.5 * (t * 6.0).sin();
        p.circle_filled(head, width * (0.9 + 0.5 * pulse), col.gamma_multiply(0.35));
        p.circle_filled(head, width * 0.55, Color32::WHITE);
    }
}

/// Little live line graph with a faded area under it.
fn paint_sparkline(p: &egui::Painter, area: Rect, data: &VecDeque<f32>, col: Color32) {
    let max = data.iter().cloned().fold(0.1f32, f32::max) * 1.15;
    let n = data.len();
    let pts: Vec<egui::Pos2> = data
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = area.left() + i as f32 * area.width() / (n - 1).max(1) as f32;
            pos2(x, area.bottom() - (v / max) * area.height())
        })
        .collect();
    // area fill as thin vertical strips fading upward
    let mut m = egui::epaint::Mesh::default();
    for (i, pt) in pts.iter().enumerate() {
        m.colored_vertex(*pt, col.gamma_multiply(0.28));
        m.colored_vertex(pos2(pt.x, area.bottom()), col.gamma_multiply(0.0));
        if i > 0 {
            let k = (i * 2) as u32;
            m.add_triangle(k - 2, k - 1, k);
            m.add_triangle(k - 1, k + 1, k);
        }
    }
    p.add(Shape::mesh(m));
    p.add(Shape::line(pts.clone(), Stroke::new(2.0, col)));
    if let Some(last) = pts.last() {
        p.circle_filled(*last, 3.5, col);
        p.circle_filled(*last, 6.5, col.gamma_multiply(0.25));
    }
}

fn spinner(ui: &mut egui::Ui, size: f32, col: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    paint_spinner(ui.painter(), r.center(), size * 0.4, ui.input(|i| i.time) as f32, col);
    ui.ctx().request_repaint();
}

fn paint_spinner(p: &egui::Painter, c: egui::Pos2, radius: f32, t: f32, col: Color32) {
    let start = t * 5.0;
    let sweep = 1.6 + (t * 2.0).sin() * 0.9;
    let pts: Vec<egui::Pos2> = (0..=24)
        .map(|i| {
            let a = start + sweep * i as f32 / 24.0;
            c + vec2(a.cos(), a.sin()) * radius
        })
        .collect();
    p.add(Shape::line(pts, Stroke::new(2.5, col)));
}

fn status_icon(ui: &mut egui::Ui, r: Rect, s: &Status, id: Id) {
    let p = ui.painter();
    let c = r.center();
    let t = ui.input(|i| i.time) as f32;
    match s {
        Status::Encoding(pr) => {
            let shown = ui.ctx().animate_value_with_time(id.with("ring"), pr.frac, 0.4);
            p.circle_filled(c, 14.5, ACCENT.gamma_multiply(0.14));
            paint_ring(p, c, 11.0, 3.0, shown, ACCENT_HI, t);
            // heartbeat dot in the middle
            p.circle_filled(c, 2.5 + 1.0 * (t * 5.0).sin().abs(), ACCENT_HI);
        }
        Status::Done { .. } => {
            // check mark "pops" in
            let k = ui.ctx().animate_bool_with_time(id.with("done"), true, 0.35);
            let s = 0.6 + 0.4 * k + (1.0 - k) * k * 0.6;
            p.circle_filled(c, 14.0 * s, GOOD.gamma_multiply(0.18));
            let pts = vec![c + vec2(-5.5, 0.5) * s, c + vec2(-1.5, 4.5) * s, c + vec2(6.0, -4.5) * s];
            p.add(Shape::line(pts, Stroke::new(2.4, GOOD)));
        }
        Status::Failed(_) | Status::Unreadable(_) => {
            p.circle_filled(c, 14.0, BAD.gamma_multiply(0.18));
            p.line_segment([c + vec2(-4.5, -4.5), c + vec2(4.5, 4.5)], Stroke::new(2.4, BAD));
            p.line_segment([c + vec2(4.5, -4.5), c + vec2(-4.5, 4.5)], Stroke::new(2.4, BAD));
        }
        Status::Reading => {
            p.circle_filled(c, 14.0, INPUT);
            paint_spinner(p, c, 7.0, t, DIM);
        }
        Status::Queued => {
            p.circle_stroke(c, 13.0, Stroke::new(1.5, BORDER));
            for i in 0..3 {
                let k = ((t * 2.0 - i as f32 * 0.3).sin() * 0.5 + 0.5) * 0.7 + 0.3;
                p.circle_filled(c + vec2((i as f32 - 1.0) * 6.0, 0.0), 2.2, DIM.gamma_multiply(k));
            }
        }
        Status::Skipped | Status::Cancelled => {
            p.circle_stroke(c, 13.0, Stroke::new(1.5, BORDER));
            p.line_segment([c + vec2(-5.0, 0.0), c + vec2(5.0, 0.0)], Stroke::new(2.2, DIM));
        }
        Status::Ready => {
            p.circle_filled(c, 14.0, INPUT);
            // small "play" triangle
            p.add(Shape::convex_polygon(
                vec![c + vec2(-3.0, -5.0), c + vec2(5.5, 0.0), c + vec2(-3.0, 5.0)],
                DIM,
                Stroke::NONE,
            ));
        }
    }
}

fn meta_line(e: &Entry) -> String {
    match (&e.info, &e.status) {
        (_, Status::Done { secs, size, .. }) => {
            let d = e.info.as_ref().map(|i| i.duration).unwrap_or(0.0);
            let x = if *secs > 0.0 { d / secs } else { 0.0 };
            format!("Finished in {}  ·  {:.1}× real-time  ·  {}", fmt_clock(*secs), x, fmt_size(*size))
        }
        (_, Status::Failed(m)) | (_, Status::Unreadable(m)) => {
            let m: String = m.chars().take(110).collect();
            m
        }
        (Some(i), _) => {
            let res = match i.height {
                0 => String::new(),
                h if h >= 2000 => "4K".into(),
                h => format!("{h}p"),
            };
            let codec = match i.vcodec.as_str() {
                "hevc" => "HEVC".to_string(),
                "h264" => "H.264".into(),
                "av1" => "AV1".into(),
                c => c.to_uppercase(),
            };
            let mut parts = vec![fmt_clock(i.duration)];
            if !res.is_empty() {
                parts.push(res);
            }
            parts.push(if i.ten_bit { format!("{codec} 10-bit") } else { codec });
            parts.push(format!("{} sub track{}", i.subs.len(), if i.subs.len() == 1 { "" } else { "s" }));
            parts.join("  ·  ")
        }
        _ => "reading tracks…".into(),
    }
}

fn paint_logo(p: &egui::Painter, r: Rect) {
    p.rect_filled(r, 11.0, ACCENT);
    let top = Rect::from_min_max(r.min, pos2(r.max.x, r.center().y));
    p.rect_filled(top, CornerRadius { nw: 11, ne: 11, sw: 0, se: 0 }, VIOLET.gamma_multiply(0.35));
    let s = r.width() / 64.0;
    let o = r.min;
    p.add(Shape::convex_polygon(
        vec![o + vec2(23.0, 11.0) * s, o + vec2(45.0, 24.0) * s, o + vec2(23.0, 37.0) * s],
        Color32::WHITE,
        Stroke::NONE,
    ));
    p.rect_filled(Rect::from_min_max(o + vec2(12.0, 43.0) * s, o + vec2(52.0, 48.0) * s), 2.5 * s, Color32::WHITE);
    p.rect_filled(Rect::from_min_max(o + vec2(19.0, 52.0) * s, o + vec2(45.0, 57.0) * s), 2.5 * s, Color32::WHITE.gamma_multiply(0.75));
}

fn paint_drop_icon(p: &egui::Painter, c: egui::Pos2, scale: f32, col: Color32) {
    let s = scale;
    p.circle_filled(c, 34.0 * s, col.gamma_multiply(0.14));
    p.circle_stroke(c, 34.0 * s, Stroke::new(1.5, col.gamma_multiply(0.5)));
    // arrow down into a tray
    let st = Stroke::new(3.0 * s, col);
    p.line_segment([c + vec2(0.0, -14.0) * s, c + vec2(0.0, 6.0) * s], st);
    p.add(Shape::line(vec![c + vec2(-8.0, -2.0) * s, c + vec2(0.0, 7.0) * s, c + vec2(8.0, -2.0) * s], st));
    p.add(Shape::line(
        vec![c + vec2(-15.0, 6.0) * s, c + vec2(-15.0, 14.0) * s, c + vec2(15.0, 14.0) * s, c + vec2(15.0, 6.0) * s],
        st,
    ));
}

// ---------------------------------------------------------------- helpers

fn fmt_time(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s >= 3600 {
        format!("{}h {:02}m", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

/// 1:05:09 / 4:07 / 0:12
fn fmt_clock(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn fmt_size(b: u64) -> String {
    let b = b as f64;
    if b >= 1e9 {
        format!("{:.2} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.0} MB", b / 1e6)
    } else if b > 0.0 {
        format!("{:.0} KB", b / 1e3)
    } else {
        "0 MB".into()
    }
}

/// "Episode 2" sorts before "Episode 10".
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn chunks(s: &str) -> Vec<(bool, String)> {
        let mut v: Vec<(bool, String)> = Vec::new();
        for c in s.to_lowercase().chars() {
            let d = c.is_ascii_digit();
            match v.last_mut() {
                Some((ld, buf)) if *ld == d => buf.push(c),
                _ => v.push((d, c.to_string())),
            }
        }
        v
    }
    let (ca, cb) = (chunks(a), chunks(b));
    for (x, y) in ca.iter().zip(cb.iter()) {
        let o = match (x.0, y.0) {
            (true, true) => {
                let (xa, ya) = (x.1.trim_start_matches('0'), y.1.trim_start_matches('0'));
                xa.len().cmp(&ya.len()).then(xa.cmp(ya))
            }
            _ => x.1.cmp(&y.1),
        };
        if o != std::cmp::Ordering::Equal {
            return o;
        }
    }
    ca.len().cmp(&cb.len())
}

fn setup_style(ctx: &egui::Context) {
    ctx.options_mut(|o| o.theme_preference = egui::ThemePreference::Dark);
    ctx.all_styles_mut(|s| {
        use egui::TextStyle;
        s.text_styles = [
            (TextStyle::Heading, FontId::new(22.0, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(14.5, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(14.5, FontFamily::Proportional)),
            (TextStyle::Small, FontId::new(12.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(12.5, FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.spacing.interact_size.y = 30.0;
        s.spacing.combo_height = 300.0;
        s.animation_time = 0.18;
        let v = &mut s.visuals;
        v.panel_fill = BG;
        v.window_fill = CARD;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.window_corner_radius = CornerRadius::same(12);
        v.menu_corner_radius = CornerRadius::same(12);
        v.extreme_bg_color = INPUT;
        v.faint_bg_color = CARD;
        v.slider_trailing_fill = true;
        v.selection.bg_fill = ACCENT;
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        v.hyperlink_color = ACCENT_HI;
        v.popup_shadow = egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(120) };
        v.window_shadow = v.popup_shadow;
        for (w, fill, stroke) in [
            (&mut v.widgets.noninteractive, CARD, BORDER),
            (&mut v.widgets.inactive, INPUT, BORDER),
            (&mut v.widgets.hovered, CARD_HOVER, ACCENT),
            (&mut v.widgets.active, CARD_HOVER, ACCENT_HI),
            (&mut v.widgets.open, CARD_HOVER, ACCENT),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, stroke);
            w.corner_radius = CornerRadius::same(9);
            w.expansion = 0.0;
        }
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
        v.widgets.hovered.fg_stroke = Stroke::new(1.5, Color32::WHITE);
        v.widgets.active.fg_stroke = Stroke::new(1.5, Color32::WHITE);
        v.widgets.inactive.bg_fill = ACCENT; // slider handle / filled part
    });

    let mut fonts = egui::FontDefinitions::default();
    let read = |names: &[&str]| -> Option<Vec<u8>> {
        names.iter().find_map(|n| std::fs::read(format!(r"C:\Windows\Fonts\{n}")).ok())
    };
    // Windows' own UI font for a native, modern look
    if let Some(b) = read(&["segoeui.ttf"]) {
        fonts.font_data.insert("segoe".into(), Arc::new(egui::FontData::from_owned(b)));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "segoe".into());
    }
    let mut bold_fam: Vec<String> = Vec::new();
    if let Some(b) = read(&["seguisb.ttf", "segoeuib.ttf"]) {
        fonts.font_data.insert("segoe-bold".into(), Arc::new(egui::FontData::from_owned(b)));
        bold_fam.push("segoe-bold".into());
    }
    bold_fam.extend(fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default());
    // Japanese/Chinese/Korean titles
    if let Some(b) = read(&["YuGothM.ttc", "meiryo.ttc", "msgothic.ttc"]) {
        fonts.font_data.insert("cjk".into(), Arc::new(egui::FontData::from_owned(b)));
        for fam in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(fam).or_default().push("cjk".into());
        }
        bold_fam.push("cjk".into());
    }
    fonts.families.insert(FontFamily::Name("bold".into()), bold_fam);
    ctx.set_fonts(fonts);
}

fn app_icon() -> egui::IconData {
    let (w, h) = (64u32, 64u32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let r = 12.0;
            let cx = fx.clamp(r, w as f32 - r);
            let cy = fy.clamp(r, h as f32 - r);
            if ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() > r {
                continue;
            }
            let i = ((y * w + x) * 4) as usize;
            let mut c = [99u8, 132, 255, 255];
            let tri = fx > 23.0 && fx < 45.0 && (fy - 24.0).abs() < (45.0 - fx) * 0.59;
            let bar1 = (12.0..52.0).contains(&fx) && (43.0..48.0).contains(&fy);
            let bar2 = (19.0..45.0).contains(&fx) && (52.0..57.0).contains(&fy);
            if tri || bar1 || bar2 {
                c = [255, 255, 255, 255];
            }
            rgba[i..i + 4].copy_from_slice(&c);
        }
    }
    egui::IconData { rgba, width: w, height: h }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("SubBurner")
            .with_inner_size([1120.0, 780.0])
            .with_min_inner_size([900.0, 620.0])
            .with_drag_and_drop(true)
            .with_icon(app_icon()),
        ..Default::default()
    };
    eframe::run_native("SubBurner", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
