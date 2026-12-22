//! jarvis-tts: Jarvis's Kokoro voice helper (1.6.41, FOUNDER-RULE Joel 21 Dec 2026 10:30pm: "I want the voice to be
//! easily interchangeable ... It should just be one command"). Loads the Kokoro model once and stays loaded; for every
//! line of text on stdin it writes one 24 kHz 16-bit WAV into --output_dir and prints its path, exactly like piper.exe,
//! so Jarvis drives both engines the same way. A failed line prints an empty line (Jarvis then uses its fallback voice).
//! Usage: jarvis-tts --kokoro <model dir> --speaker <name or id> --output_dir <dir> [--threads N] [--speed 1.0]
//!        jarvis-tts --supertonic <model dir> --speaker <0-9> --output_dir <dir>   (1.6.46: natural voices, about 4 times lighter)
//!        jarvis-tts --listen <Parakeet model dir>   (1.6.46: the quick speech reader; see fn listen)
//!        jarvis-tts --kokoro <dir> --list       (prints "id name" per speaker)
use std::io::{BufRead, Write};
mod words;

fn arg(args: &[String], k: &str) -> Option<String> {
    args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned()
}

fn wav(samples: &[f32], rate: u32) -> Vec<u8> {
    let data = samples.len() as u32 * 2;
    let mut b = Vec::with_capacity(44 + data as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        b.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    b
}

/// Speaker names in model order (Kokoro v1.0 multi-lang, 54 voices); "bm_george" or "george" both work.
const NAMES: &str = "af_alloy,af_aoede,af_bella,af_heart,af_jessica,af_kore,af_nicole,af_nova,af_river,af_sarah,af_sky,am_adam,am_echo,am_eric,am_fenrir,am_liam,am_michael,am_onyx,am_puck,am_santa,bf_alice,bf_emma,bf_isabella,bf_lily,bm_daniel,bm_fable,bm_george,bm_lewis,ef_dora,em_alex,ff_siwis,hf_alpha,hf_beta,hm_omega,hm_psi,if_sara,im_nicola,jf_alpha,jf_gongitsune,jf_nezumi,jf_tebukuro,jm_kumo,pf_dora,pm_alex,pm_santa,zf_xiaobei,zf_xiaoni,zf_xiaoxiao,zf_xiaoyi,zm_yunjian,zm_yunxi,zm_yunxia,zm_yunyang,em_santa";

fn speaker_id(s: &str) -> Option<i32> {
    if let Ok(n) = s.parse::<i32>() {
        return Some(n);
    }
    let s = s.to_lowercase();
    NAMES.split(',').position(|n| n == s || n.get(3..) == Some(s.as_str())).map(|i| i as i32)
}

/// 1.6.46 (Joel 22 Dec 2026: "Oftentimes I do see it getting many words wrong"): the quick reader behind the words in the bubble
/// and the early starts, NVIDIA Parakeet unified 0.6b (int8). Words wrong on the same 48 Australian clips, clean / room noise / heavy
/// noise: whisper tiny (before) loops / 9.3% / 25.3%, Moonshine base 3.2 / 6.5 / 17.2, Parakeet 3.8 / 4.9 / 5.3, at tiny's
/// processor cost (ops/jarvis-rs/asr-eval-22dec). stdin: u32 LE sample count, then that many f32 LE (16 kHz mono); stdout: one line.
fn listen(dir: &str) {
    use std::io::Read;
    let p = |f: &str| Some(std::path::Path::new(dir).join(f).to_string_lossy().into_owned());
    let mut cfg = sherpa_onnx::OfflineRecognizerConfig::default();
    cfg.model_config.transducer.encoder = p("encoder.int8.onnx");
    cfg.model_config.transducer.decoder = p("decoder.int8.onnx");
    cfg.model_config.transducer.joiner = p("joiner.int8.onnx");
    cfg.model_config.tokens = p("tokens.txt");
    cfg.model_config.model_type = Some("nemo_transducer".into());
    cfg.model_config.num_threads = std::thread::available_parallelism().map(|n| (n.get() as i32 * 3 / 4).clamp(2, 6)).unwrap_or(2);
    cfg.model_config.provider = Some("cpu".into());
    let Some(reader) = sherpa_onnx::OfflineRecognizer::create(&cfg) else {
        eprintln!("jarvis-tts: could not load the quick reader from {dir}");
        std::process::exit(3);
    };
    let (mut input, stdout) = (std::io::stdin().lock(), std::io::stdout());
    let mut n = [0u8; 4];
    println!("ready");
    while input.read_exact(&mut n).is_ok() {
        let count = u32::from_le_bytes(n) as usize;
        if count > 16_000 * 120 {
            break;
        }
        let mut raw = vec![0u8; count * 4];
        if input.read_exact(&mut raw).is_err() {
            break;
        }
        let audio: Vec<f32> = raw.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        let stream = reader.create_stream();
        stream.accept_waveform(16_000, &audio);
        reader.decode(&stream);
        let text = stream.get_result().map(|r| r.text).unwrap_or_default();
        let mut o = stdout.lock();
        let _ = writeln!(o, "{}", text.replace(['\r', '\n'], " ").trim());
        let _ = o.flush();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(dir) = arg(&args, "--listen") {
        return listen(&dir);
    }
    let natural = arg(&args, "--supertonic");
    let Some(dir) = natural.clone().or_else(|| arg(&args, "--kokoro")) else {
        eprintln!("usage: jarvis-tts --kokoro <dir> --speaker <name> --output_dir <dir>");
        std::process::exit(2);
    };
    if args.iter().any(|a| a == "--list") {
        for (i, n) in NAMES.split(',').enumerate() {
            println!("{i} {n}");
        }
        return;
    }
    let sid = speaker_id(&arg(&args, "--speaker").unwrap_or_else(|| "bm_george".into())).unwrap_or(26);
    let name = if natural.is_some() { "natural" } else { NAMES.split(',').nth(sid as usize).unwrap_or("") };
    // British voices read with British pronunciation, the rest with American.
    let lang = if name.starts_with('b') { "en-gb" } else { "en-us" };
    let speed: f32 = arg(&args, "--speed").and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let threads: i32 = arg(&args, "--threads").and_then(|s| s.parse().ok()).unwrap_or_else(|| {
        std::thread::available_parallelism().map(|n| (n.get() as i32 / 2).clamp(1, 4)).unwrap_or(2)
    });
    let out = std::path::PathBuf::from(arg(&args, "--output_dir").unwrap_or_else(|| ".".into()));
    let _ = std::fs::create_dir_all(&out);
    let p = |f: &str| Some(std::path::Path::new(&dir).join(f).to_string_lossy().into_owned());
    let mut cfg = sherpa_onnx::OfflineTtsConfig::default();
    let known = if natural.is_some() {
        cfg.model.supertonic.duration_predictor = p("duration_predictor.int8.onnx");
        cfg.model.supertonic.text_encoder = p("text_encoder.int8.onnx");
        cfg.model.supertonic.vector_estimator = p("vector_estimator.int8.onnx");
        cfg.model.supertonic.vocoder = p("vocoder.int8.onnx");
        cfg.model.supertonic.tts_json = p("tts.json");
        cfg.model.supertonic.unicode_indexer = p("unicode_indexer.bin");
        cfg.model.supertonic.voice_style = p("voice.bin");
        Default::default()
    } else {
    cfg.model.kokoro.model = p("model.int8.onnx");
    cfg.model.kokoro.voices = p("voices.bin");
    cfg.model.kokoro.tokens = p("tokens.txt");
    cfg.model.kokoro.data_dir = p("espeak-ng-data");
    cfg.model.kokoro.dict_dir = p("dict");
    // Word lists: ours (EXTRA, written next to the WAVs), then the voice's own accent, then the other one.
    let extra = out.join("jarvis-words.txt");
    let _ = std::fs::write(&extra, words::EXTRA);
    let (first, second) = if lang == "en-gb" { ("lexicon-gb-en.txt", "lexicon-us-en.txt") } else { ("lexicon-us-en.txt", "lexicon-gb-en.txt") };
    let lists = [extra.clone(), std::path::Path::new(&dir).join(first), std::path::Path::new(&dir).join(second)];
    cfg.model.kokoro.lexicon = Some(lists.iter().map(|f| f.to_string_lossy().into_owned()).collect::<Vec<_>>().join(","));
    cfg.model.kokoro.lang = Some(lang.into());
    cfg.model.kokoro.length_scale = 1.0;
    words::load_known(&lists[1..])
    };
    cfg.model.num_threads = threads;
    cfg.model.provider = Some("cpu".into());
    cfg.max_num_sentences = 1;
    cfg.silence_scale = 0.2;
    let Some(tts) = sherpa_onnx::OfflineTts::create(&cfg) else {
        eprintln!("jarvis-tts: could not load the voice from {dir}");
        std::process::exit(3);
    };
    let rate = tts.sample_rate() as u32;
    eprintln!("jarvis-tts: ready, speaker {sid} {name}, {lang}, {threads} threads, {rate} Hz");
    let stdout = std::io::stdout();
    let mut n: u64 = 0;
    for line in std::io::stdin().lock().lines() {
        let Ok(text) = line else { break };
        let text = text.trim();
        let mut o = stdout.lock();
        if text.is_empty() {
            let _ = writeln!(o);
            let _ = o.flush();
            continue;
        }
        let cfg_g = sherpa_onnx::GenerationConfig { sid, speed, ..Default::default() };
        let t = std::time::Instant::now();
        let text = words::speakable(text, &known);
        let audio = tts.generate_with_config(&text, &cfg_g, None::<fn(&[f32], f32) -> bool>);
        let path = audio.and_then(|a| {
            let s = a.samples();
            if s.is_empty() {
                return None;
            }
            n += 1;
            let f = out.join(format!("k{}-{n}.wav", std::process::id()));
            std::fs::write(&f, wav(s, a.sample_rate() as u32)).ok()?;
            eprintln!("jarvis-tts: {} ms for {:.2} s of speech", t.elapsed().as_millis(), s.len() as f32 / a.sample_rate() as f32);
            Some(f)
        });
        let _ = writeln!(o, "{}", path.map(|p| p.display().to_string()).unwrap_or_default());
        let _ = o.flush();
    }
}
