use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use filmcraft_engine::Session;
use filmcraft_export::{ExportSettings, Format};
use filmcraft_media::generators::GeneratorSource;
use filmcraft_media::{DemoScene, Generator, MediaSource, SharedSource};
use filmcraft_project::{ItemId, ItemKind, Label, MediaClip, MediaRef, Project, SequenceSettings, TrackKind};
use filmcraft_time::{FrameRate, Tick, TimeRange};
use serde_json::{Value, json};

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn generated_fixture(secs: u32) -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures/export-bench");

    let path = dir.join(format!("citynight1080_{secs}s.mp4"));

    if path.exists() {
        return Some(path);
    }

    std::fs::create_dir_all(&dir).ok()?;

    let tmp = dir.join(format!(".tmp{}.mp4", std::process::id()));
    let (w, h, rate) = (1920, 1080, FrameRate::FPS_23_976);

    let dur = rate.tick_of(rate.frame_at(Tick::from_seconds_f64(f64::from(secs))));

    let scene = Generator::Demo(DemoScene::CityNight);
    let src = GeneratorSource::new(scene.clone(), w, h, rate, dur);

    let mut p = Project::new("fixture");

    let clip = MediaClip {
        media: MediaRef::Generator(scene),
        info: src.info().clone(),
        interpret: Default::default(),
        mark_in: None,
        mark_out: None,
        markers: vec![],
        offline: false,
        proxy: None,
        proxy_made_from: None,
        identity: None,
        last_read: None,
    };

    let item = p.add_item("scene", Label::Iris, ItemKind::Media(Box::new(clip)), None);

    let seq = p.new_sequence("s", SequenceSettings { width: w, height: h, frame_rate: rate, ..Default::default() }, 1, 1, None);

    let range = TimeRange::new(Tick::ZERO, dur);

    let mut v = p.make_track_item(item, TrackKind::Video, Tick::ZERO, range, rate)?;

    for e in &mut v.effects {
        filmcraft_project::resolve_auto_points(e, (w, h), (w, h));
    }

    let a = p.make_track_item(item, TrackKind::Audio, Tick::ZERO, range, rate)?;

    let q = p.sequence_mut(seq)?;
    q.video_tracks[0].items.push(v);
    q.audio_tracks[0].items.push(a);

    let settings = ExportSettings { format: Format::H264, path: tmp.to_string_lossy().into_owned(), bitrate_kbps: 20_000, ..Default::default() };

    let shared: SharedSource = Arc::new(src);

    let provider = move |id: ItemId| (id == item).then(|| shared.clone());

    eprintln!("generating {}", path.display());

    filmcraft_export::export(&Arc::new(p), seq, &settings, &provider, &Default::default()).ok()?;

    std::fs::rename(&tmp, &path).ok()?;

    Some(path)
}

fn ffmpeg_fixture(secs: u32) -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures/export-bench");

    let path = dir.join(format!("src1080_{secs}s.mp4"));

    if path.exists() {
        return Some(path);
    }

    std::fs::create_dir_all(&dir).ok()?;

    let tmp = dir.join(format!(".tmp{}.mp4", std::process::id()));

    let src = format!("testsrc2=s=1920x1080:r=24000/1001:d={secs},noise=alls=6:allf=t");

    let ok = Command::new(std::env::var_os("FILMCRAFT_FFMPEG").unwrap_or_else(|| "ffmpeg".into()))
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", &src, "-f", "lavfi", "-i", &format!("sine=f=440:d={secs}")])
        .args(["-c:a", "aac", "-shortest", "-c:v", "libx264", "-preset", "fast", "-crf", "20", "-pix_fmt", "yuv420p"])
        .arg(&tmp)
        .status()
        .ok()?
        .success();

    if !ok {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }

    std::fs::rename(&tmp, &path).ok()?;

    Some(path)
}

fn session(src: &Path) -> Session {
    let mut s = Session::default();

    let r = s.execute("file.import", json!({ "paths": [src.to_string_lossy()] })).expect("import");

    let item = ItemId(r["items"].as_array().and_then(|a| a.first()).and_then(Value::as_u64).expect("imported item"));

    let info = s.project.item(item).and_then(|i| i.as_media()).map(|m| m.info.clone()).expect("media");

    let v = info.video.clone().expect("video stream");
    let rate = v.frame_rate;

    s.edit("bench", |p, st| {
        let settings = SequenceSettings { width: v.width, height: v.height, frame_rate: rate, ..SequenceSettings::default() };

        let seq = p.new_sequence("Bench", settings, 1, 1, None);

        let d = p.item(item).map(|i| i.duration()).unwrap_or(Tick::ZERO);

        let range = TimeRange::new(Tick::ZERO, d);

        let mut vi = p.make_track_item(item, TrackKind::Video, Tick::ZERO, range, rate).expect("video item");

        for e in &mut vi.effects {
            filmcraft_project::resolve_auto_points(e, (v.width, v.height), (v.width, v.height));
        }

        let ai = p.make_track_item(item, TrackKind::Audio, Tick::ZERO, range, rate).expect("audio item");

        let q = p.sequence_mut(seq).expect("sequence");

        q.video_tracks[0].items.push(vi);
        q.audio_tracks[0].items.push(ai);

        st.active_sequence = Some(seq);
        st.open_sequences = vec![seq];

        Ok(())
    })
    .expect("sequence");

    s
}

fn main() {
    let args: Vec<String> = std::env::args().collect();

    let runs: usize = arg(&args, "--runs").and_then(|v| v.parse().ok()).unwrap_or(7).max(1);

    let secs: u32 = arg(&args, "--secs").and_then(|v| v.parse().ok()).unwrap_or(10).max(1);

    let format = arg(&args, "--format").unwrap_or_else(|| "h264".into());

    let src = match arg(&args, "--source") {
        Some(p) => PathBuf::from(p),
        None => ffmpeg_fixture(secs).or_else(|| generated_fixture(secs)).expect("could not write source fixture"),
    };

    let keep = arg(&args, "--keep").map(PathBuf::from);

    let bench_dir = dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join("Desktop").join("FilmCraft-Benchmark");

    let _ = std::fs::create_dir_all(&bench_dir);

    let out = keep.clone().unwrap_or_else(|| bench_dir.join("out.mp4"));

    let mut s = session(&src);
    filmcraft_platform::register();

    let mut times = Vec::new();
    let mut stages = Vec::new();

    eprintln!("=== FILMCRAFT HARDWARE BENCHMARK ===");
    eprintln!("hardwareEncoding: auto");
    eprintln!("gpuRendering: off");
    eprintln!("format: {format}");
    eprintln!("runs: {runs}");

    for i in 0..runs {
        let s0 = filmcraft_export::stage_times();
        let t0 = Instant::now();

        let r = s.execute(
            "file.exportMedia",
            json!({
                "path": out.to_string_lossy(),
                "format": format,
                "hardwareEncoding": "auto",
                "gpuRendering": "off",
                "wait": true
            }),
        );

        let dt = t0.elapsed().as_secs_f64();

        let r = match r {
            Ok(result) => result,
            Err(e) => panic!("export: {e}"),
        };

        // Print complete export response
        eprintln!("\n=== FULL EXPORT RESPONSE RUN {i} ===");
        eprintln!("{:#}", r);

        // Read export result
        let res = &r["result"];

        eprintln!("\n=== ENCODER REPORT RUN {i} ===");

        eprintln!("encoder: {}", res.get("encoder").and_then(|v| v.as_str()).unwrap_or("none"));

        eprintln!("encoder_id: {}", res.get("encoderId").and_then(|v| v.as_str()).unwrap_or("none"));

        if let Some(warnings) = res.get("warnings").and_then(|v| v.as_array()) {
            for w in warnings {
                eprintln!("warning: {}", w.as_str().unwrap_or(""));
            }
        }

        if let Some(e) = s.jobs.last().and_then(|j| j.progress.error.lock().ok().and_then(|g| g.clone())) {
            panic!("export: {e}");
        }

        let bytes = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);

        eprintln!("run {i}: {dt:.3} s, {bytes} bytes");
        let abs_out = std::fs::canonicalize(&out).unwrap_or_else(|_| out.clone());
        eprintln!("output: {}", abs_out.display());

        times.push(dt);

        stages = filmcraft_export::stage_times().iter().zip(&s0).map(|((st, b), (_, a))| (st.name(), (*b - *a) as f64 / 1e9)).collect();
    }

    let mut sorted = times.clone();
    sorted.sort_by(f64::total_cmp);

    println!("export {format}: runs {runs}, median {:.3} s, min {:.3} s", sorted[runs / 2], sorted[0]);

    println!("stages (last run): {}", stages.iter().map(|(n, s)| format!("{n} {s:.3}")).collect::<Vec<_>>().join(", "));
}
